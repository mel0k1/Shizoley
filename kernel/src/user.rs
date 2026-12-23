use crate::serial_println;
use crate::{elf, gdt, initrd, ipc, memory, sched, task};
use alloc::sync::Arc;
use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};
use x86_64::structures::paging::{Page, PageTableFlags};
use x86_64::VirtAddr;
pub const USER_STACK_BASE: u64 = 0x1810_0000;
pub const USER_STACK_TOP: u64 = 0x1820_0000;
pub const USER_HEAP_BASE: u64 = 0x1860_0000;
pub const USER_HEAP_LIMIT: u64 = 0x1900_0000;
const HEAP_ERR: u64 = (-1i64) as u64;
fn map_zeroed_page(aspace: &mut task::AddressSpace, addr: u64) -> Result<(), &'static str> {
    let flags =
        PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;
    let page = Page::containing_address(VirtAddr::new(addr));
    let frame = memory::alloc_frame().ok_or("no frames")?;
    let mapped = match aspace.map_user_page(page, frame, flags) {
        Ok(v) => v,
        Err(_) => {
            memory::dealloc_frame(frame);
            return Err("map");
        }
    };
    if !mapped {
        memory::dealloc_frame(frame);
        return Err("map");
    }
    let dst = memory::phys_to_virt(frame.start_address()).as_mut_ptr::<u8>();
    unsafe { core::ptr::write_bytes(dst, 0, 4096) };
    Ok(())
}
const INITRD_PAGES: u64 = (initrd::INITRD_SIZE as u64).div_ceil(0x1000);
static NEXT_PID: AtomicU64 = AtomicU64::new(1);
fn map_zeroed_range(
    aspace: &mut task::AddressSpace,
    base: u64,
    top: u64,
    what: &str,
) -> Result<(), &'static str> {
    let mut addr = base;
    while addr < top {
        map_zeroed_page(aspace, addr)?;
        addr += 0x1000;
    }
    let _ = what;
    Ok(())
}
pub fn heap_grow(proc: &Arc<task::Process>, pages: u64) -> u64 {
    if pages == 0 || pages > 64 {
        return HEAP_ERR;
    }
    let mut top = proc.heap_top.load(Ordering::Acquire);
    loop {
        let new_top = top.saturating_add(pages.saturating_mul(0x1000));
        if new_top > USER_HEAP_LIMIT {
            return HEAP_ERR;
        }
        match proc
            .heap_top
            .compare_exchange(top, new_top, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => break,
            Err(v) => top = v,
        }
    }
    let mut ok = true;
    {
        let mut aspace = proc.aspace.lock();
        for i in 0..pages {
            if map_zeroed_page(&mut aspace, top + i * 0x1000).is_err() {
                ok = false;
                break;
            }
            x86_64::instructions::tlb::flush(VirtAddr::new(top + i * 0x1000));
        }
    }
    if ok {
        top
    } else {
        HEAP_ERR
    }
}
fn map_initrd(aspace: &mut task::AddressSpace) -> Result<(), &'static str> {
    use x86_64::structures::paging::{Mapper, OffsetPageTable};
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::NO_EXECUTE
        | PageTableFlags::BIT_9;
    let root = *memory::KERNEL_PML4.get().expect("kernel pml4");
    let kmapper = unsafe {
        OffsetPageTable::new(
            &mut *(memory::phys_to_virt(root.start_address()).as_mut_ptr()),
            memory::phys_offset(),
        )
    };
    let blob = initrd::initrd_vaddr();
    for i in 0..INITRD_PAGES {
        let kpage = Page::containing_address(VirtAddr::new(blob + i * 0x1000));
        let frame = kmapper
            .translate_page(kpage)
            .expect("initrd: kernel page unmapped");
        let upage = Page::containing_address(VirtAddr::new(initrd::INITRD_BASE + i * 0x1000));
        aspace
            .map_user_page(upage, frame, flags)
            .map_err(|_| "initrd map failed")?;
    }
    Ok(())
}
pub fn spawn_process(name: &str) -> Option<u64> {
    crate::serial::raw_com1(b"[spawn] A\r\n");
    let image = initrd::lookup(name)?;
    let mut aspace = task::AddressSpace::new_user().ok()?;
    crate::serial::raw_com1(b"[spawn] B\r\n");
    memory::set_atag(memory::T_UREL);
    let loaded = match elf::load(image, &mut aspace) {
        Ok(l) => l,
        Err(e) => {
            serial_println!("[spawn] elf '{}' rejected: {}", name, e);
            aspace.teardown();
            return None;
        }
    };
    let stack_range = (USER_STACK_BASE, USER_STACK_TOP);
    let initrd_range = (
        initrd::INITRD_BASE,
        initrd::INITRD_BASE + initrd::INITRD_SIZE as u64,
    );
    for (s, e) in &loaded.ranges {
        for (rs, re) in [stack_range, initrd_range] {
            if *s < re && rs < *e {
                serial_println!("[spawn] elf '{}' overlaps reserved region", name);
                aspace.teardown();
                return None;
            }
        }
    }
    crate::serial::raw_com1(b"[spawn] C\r\n");
    if map_zeroed_range(&mut aspace, USER_STACK_BASE, USER_STACK_TOP, "user stack").is_err() {
        aspace.teardown();
        return None;
    }
    if let Err(e) = map_initrd(&mut aspace) {
        serial_println!("[spawn] initrd '{}' rejected: {}", name, e);
        aspace.teardown();
        return None;
    }
    crate::serial::raw_com1(b"[spawn] D\r\n");
    memory::set_atag(memory::T_MISC);
    let pid = NEXT_PID.fetch_add(1, Ordering::AcqRel);
    let proc = Arc::new(task::Process::new(pid, name, aspace));
    ipc::register(&proc);
    let tid = sched::spawn_user(
        "main",
        proc,
        loaded.entry,
        VirtAddr::new(USER_STACK_TOP - 8),
        0,
    );
    serial_println!(
        "[paparaci] spawned '{}' from initrd: {} bytes, entry {:#x}, pid {} tid {}",
        name,
        image.len(),
        loaded.entry,
        pid,
        tid
    );
    Some(pid)
}
pub unsafe fn enter_ring3(entry: VirtAddr, stack_top: VirtAddr, arg: u64) -> ! {
    // arg rides rdi, sysv-shaped
    let code = (gdt::USER_CODE | 3) as u64;
    let data = (gdt::USER_DATA | 3) as u64;
    asm!(
        "mov ds, {d:x}",
        "mov es, {d:x}",
        "mov fs, {d:x}",
        "mov gs, {d:x}",
        "push {d}",
        "push {sp}",
        "push {fl}",
        "push {c}",
        "push {ip}",
        "iretq",
        d = in(reg) data,
        c = in(reg) code,
        sp = in(reg) stack_top.as_u64(),
        fl = in(reg) 0x3202u64,
        ip = in(reg) entry.as_u64(),
        in("rdi") arg,
        options(noreturn)
    );
}
