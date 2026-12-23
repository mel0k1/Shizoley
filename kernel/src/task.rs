use crate::ipc::Message;
use crate::memory;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::arch::{asm, global_asm};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use spin::Mutex;
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::mapper::UnmapError;
use x86_64::structures::paging::page_table::PageTableEntry;
use x86_64::structures::paging::{
    Mapper, OffsetPageTable, Page, PageTable, PageTableFlags, PhysFrame, Size4KiB,
};
use x86_64::VirtAddr;
const KSTACK_SIZE: usize = 32 * 1024;
pub const USER_LIMIT: u64 = 0x0000_8000_0000_0000;
// lower half is a private copy, upper half is shared
pub struct AddressSpace {
    pub(crate) pml4: PhysFrame<Size4KiB>,
}
impl AddressSpace {
    pub fn kernel() -> Self {
        AddressSpace {
            pml4: *memory::KERNEL_PML4.get().expect("kernel pml4 not set"),
        }
    }
    pub fn new_user() -> Result<Self, &'static str> {
        memory::set_atag(memory::T_PT);
        let root = memory::alloc_frame().ok_or("no frames for user pml4")?;
        memory::retag(root.start_address().as_u64(), memory::T_PML4);
        unsafe { zero_frame(root) };
        let kernel_root = unsafe {
            &*(memory::phys_to_virt(Self::kernel().pml4.start_address()).as_ptr::<PageTable>())
        };
        let new_root: &mut PageTable =
            unsafe { &mut *(memory::phys_to_virt(root.start_address()).as_mut_ptr()) };
        for i in 0..512 {
            let entry = kernel_root[i].clone();
            if !entry.flags().contains(PageTableFlags::PRESENT) {
                continue;
            }
            new_root[i] = if i >= 256 {
                entry
            } else {
                let mut e = entry;
                e.set_flags(e.flags() | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::BIT_9);
                e
            };
        }
        memory::set_atag(memory::T_MISC);
        Ok(AddressSpace { pml4: root })
    }
    fn copy_table(entry: &PageTableEntry) -> Option<PhysFrame<Size4KiB>> {
        let frame = memory::alloc_frame()?;
        unsafe { zero_frame(frame) };
        let src: &PageTable = unsafe { &*(memory::phys_to_virt(entry.addr()).as_ptr()) };
        let dst: &mut PageTable =
            unsafe { &mut *(memory::phys_to_virt(frame.start_address()).as_mut_ptr()) };
        for i in 0..512 {
            let mut child = src[i].clone();
            if child.flags().contains(PageTableFlags::PRESENT) {
                child.set_flags(child.flags() | PageTableFlags::BIT_9);
            }
            dst[i] = child;
        }
        Some(frame)
    }
    fn ensure_private(&mut self, page: Page<Size4KiB>) {
        unsafe {
            let root: &mut PageTable =
                &mut *(memory::phys_to_virt(self.pml4.start_address()).as_mut_ptr());
            let p4 = usize::from(page.p4_index());
            let e4 = root[p4].clone();
            if e4.flags().contains(PageTableFlags::PRESENT)
                && e4.flags().contains(PageTableFlags::BIT_9)
            {
                if let Some(f) = Self::copy_table(&e4) {
                    let mut e = e4;
                    e.set_addr(f.start_address(), e.flags() & !PageTableFlags::BIT_9);
                    root[p4] = e;
                }
            }
            let e4 = root[p4].clone();
            if !e4.flags().contains(PageTableFlags::PRESENT)
                || e4.flags().contains(PageTableFlags::HUGE_PAGE)
            {
                return;
            }
            let l3: &mut PageTable = &mut *(memory::phys_to_virt(e4.addr()).as_mut_ptr());
            let p3 = usize::from(page.p3_index());
            let e3 = l3[p3].clone();
            if e3.flags().contains(PageTableFlags::PRESENT)
                && e3.flags().contains(PageTableFlags::BIT_9)
                && !e3.flags().contains(PageTableFlags::HUGE_PAGE)
            {
                if let Some(f) = Self::copy_table(&e3) {
                    let mut e = e3;
                    e.set_addr(f.start_address(), e.flags() & !PageTableFlags::BIT_9);
                    l3[p3] = e;
                }
            }
            let e3 = l3[p3].clone();
            if !e3.flags().contains(PageTableFlags::PRESENT)
                || e3.flags().contains(PageTableFlags::HUGE_PAGE)
            {
                return;
            }
            let l2: &mut PageTable = &mut *(memory::phys_to_virt(e3.addr()).as_mut_ptr());
            let p2 = usize::from(page.p2_index());
            let e2 = l2[p2].clone();
            if e2.flags().contains(PageTableFlags::PRESENT)
                && e2.flags().contains(PageTableFlags::BIT_9)
                && !e2.flags().contains(PageTableFlags::HUGE_PAGE)
            {
                if let Some(f) = Self::copy_table(&e2) {
                    let mut e = e2;
                    e.set_addr(f.start_address(), e.flags() & !PageTableFlags::BIT_9);
                    l2[p2] = e;
                }
            }
        }
    }
    fn mapper(&mut self) -> OffsetPageTable<'_> {
        let virt = memory::phys_to_virt(self.pml4.start_address());
        unsafe { OffsetPageTable::new(&mut *(virt.as_mut_ptr()), memory::phys_offset()) }
    }

    // mark every existing ancestor of the page user-walkable
    // absent ancestors: raw must stay zero for is_unused()
    fn mark_user_ancestors(&mut self, page: Page<Size4KiB>) {
        let root: &mut PageTable =
            unsafe { &mut *(memory::phys_to_virt(self.pml4.start_address()).as_mut_ptr()) };
        let pml4e = &mut root[page.p4_index()];
        if !pml4e.flags().contains(PageTableFlags::PRESENT) {
            // absent ancestors are built by map_to with parent_flags (which
            // include USER); touching them here would flip the entry's raw
            return;
        }
        pml4e.set_flags(pml4e.flags() | PageTableFlags::USER_ACCESSIBLE);
        let pdpt: &mut PageTable =
            unsafe { &mut *(memory::phys_to_virt(pml4e.addr()).as_mut_ptr()) };
        let pdpte = &mut pdpt[page.p3_index()];
        if pdpte.flags().contains(PageTableFlags::PRESENT) {
            pdpte.set_flags(pdpte.flags() | PageTableFlags::USER_ACCESSIBLE);
        }
    }
    pub fn map_user_page(
        &mut self,
        page: Page<Size4KiB>,
        frame: PhysFrame<Size4KiB>,
        flags: PageTableFlags,
    ) -> Result<bool, x86_64::structures::paging::mapper::MapToError<Size4KiB>> {
        self.ensure_private(page);
        self.mark_user_ancestors(page);
        let mut mapper = self.mapper();
        let parent_flags =
            PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::USER_ACCESSIBLE;
        match unsafe {
            mapper.map_to_with_table_flags(
                page,
                frame,
                flags,
                parent_flags,
                &mut memory::GlobalFrames,
            )
        } {
            Ok(flush) => {
                flush.flush();
                Ok(true)
            }
            Err(x86_64::structures::paging::mapper::MapToError::PageAlreadyMapped(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }
    pub fn translate_page(&mut self, page: Page<Size4KiB>) -> Option<PhysFrame<Size4KiB>> {
        self.mapper().translate_page(page).ok()
    }
    pub fn walk_leaf(&mut self, addr: VirtAddr) -> Option<(PhysFrame<Size4KiB>, PageTableFlags)> {
        let p4: &PageTable =
            unsafe { &*(memory::phys_to_virt(self.pml4.start_address()).as_ptr()) };
        let e4 = &p4[addr.p4_index()];
        if !e4.flags().contains(PageTableFlags::PRESENT) {
            return None;
        }
        let p3: &PageTable = unsafe { &*(memory::phys_to_virt(e4.addr()).as_ptr()) };
        let e3 = &p3[addr.p3_index()];
        if !e3.flags().contains(PageTableFlags::PRESENT)
            || e3.flags().contains(PageTableFlags::HUGE_PAGE)
        {
            return None;
        }
        let p2: &PageTable = unsafe { &*(memory::phys_to_virt(e3.addr()).as_ptr()) };
        let e2 = &p2[addr.p2_index()];
        if !e2.flags().contains(PageTableFlags::PRESENT)
            || e2.flags().contains(PageTableFlags::HUGE_PAGE)
        {
            return None;
        }
        let p1: &PageTable = unsafe { &*(memory::phys_to_virt(e2.addr()).as_ptr()) };
        let e1 = &p1[addr.p1_index()];
        if !e1.flags().contains(PageTableFlags::PRESENT)
            || e1.flags().contains(PageTableFlags::HUGE_PAGE)
        {
            return None;
        }
        Some((PhysFrame::containing_address(e1.addr()), e1.flags()))
    }
    pub fn write_bytes(&mut self, mut addr: u64, mut data: &[u8]) -> bool {
        while !data.is_empty() {
            if addr >= USER_LIMIT {
                return false;
            }
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(addr));
            let Some((frame, flags)) = self.walk_leaf(page.start_address()) else {
                return false;
            };
            if !flags.contains(PageTableFlags::USER_ACCESSIBLE)
                || !flags.contains(PageTableFlags::WRITABLE)
            {
                return false;
            }
            let off = (addr & 0xFFF) as usize;
            let n = core::cmp::min(4096 - off, data.len());
            let dst = memory::phys_to_virt(frame.start_address()).as_mut_ptr::<u8>();
            unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), dst.add(off), n) };
            addr += n as u64;
            data = &data[n..];
        }
        true
    }
    pub fn read_bytes(&mut self, mut addr: u64, buf: &mut [u8]) -> bool {
        let mut off = 0usize;
        while off < buf.len() {
            if addr >= USER_LIMIT {
                return false;
            }
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(addr));
            let Some((frame, flags)) = self.walk_leaf(page.start_address()) else {
                return false;
            };
            if !flags.contains(PageTableFlags::USER_ACCESSIBLE) {
                return false;
            }
            let page_off = (addr & 0xFFF) as usize;
            let n = core::cmp::min(4096 - page_off, buf.len() - off);
            let src = memory::phys_to_virt(frame.start_address()).as_ptr::<u8>();
            unsafe {
                core::ptr::copy_nonoverlapping(src.add(page_off), buf.as_mut_ptr().add(off), n)
            };
            addr += n as u64;
            off += n;
        }
        true
    }
    pub fn unmap_user_page(&mut self, page: Page<Size4KiB>) -> Option<PhysFrame<Size4KiB>> {
        let mut mapper = self.mapper();
        match mapper.unmap(page) {
            Ok((frame, flush)) => {
                flush.flush();
                Some(frame)
            }
            Err(UnmapError::PageNotMapped) => None,
            Err(_) => None,
        }
    }
    // BIT_9 leaves are kernel-owned, never freed here
    pub fn teardown(&mut self) -> u64 {
        memory::set_dtag(memory::T_TD);
        let mut freed = 0u64;
        unsafe {
            let root: &mut PageTable =
                &mut *(memory::phys_to_virt(self.pml4.start_address()).as_mut_ptr());
            for i in 0..256 {
                let e = root[i].clone();
                if !e.flags().contains(PageTableFlags::PRESENT) {
                    continue;
                }
                freed += free_subtree(&e, 4, (i as u64) << 39);
                root[i] = PageTableEntry::new();
            }
        }
        if memory::dealloc_frame(self.pml4) {
            freed += 1;
        }
        memory::set_dtag(memory::T_MISC);
        freed
    }

}
unsafe fn free_subtree(entry: &PageTableEntry, level: u8, va: u64) -> u64 {
    if !entry.flags().contains(PageTableFlags::PRESENT)
        || entry.flags().contains(PageTableFlags::BIT_9)
    {
        return 0;
    }
    if level > 1 && !entry.flags().contains(PageTableFlags::HUGE_PAGE) {
        let mut freed = 0u64;
        let table: &PageTable = &*(memory::phys_to_virt(entry.addr()).as_ptr());
        let shift = 12 + 9 * (level as u64 - 2);
        for i in 0..512 {
            freed += free_subtree(&table[i], level - 1, va | ((i as u64) << shift));
        }
        let taddr = entry.addr().as_u64();
        let kernel_owned = entry.flags().contains(PageTableFlags::BIT_9)
            || memory::tag_of(taddr) == memory::T_KERN;
        if kernel_owned {
        } else if memory::dealloc_frame(PhysFrame::containing_address(entry.addr())) {
            freed += 1;
        }
        return freed;
    }
    let f = entry.flags();
    if f.contains(PageTableFlags::USER_ACCESSIBLE)
        && !f.contains(PageTableFlags::BIT_9)
        && memory::dealloc_frame(PhysFrame::containing_address(entry.addr()))
    {
        let _ = va;
        return 1;
    }
    0
}
unsafe fn zero_frame(frame: PhysFrame<Size4KiB>) {
    let virt = memory::phys_to_virt(frame.start_address());
    core::ptr::write_bytes(virt.as_mut_ptr::<u8>(), 0, 4096);
}
pub struct Process {
    pub id: u64,
    pub name: String,
    pub pml4: PhysFrame<Size4KiB>,
    pub aspace: Mutex<AddressSpace>,
    pub mailbox: Mutex<VecDeque<Message>>,
    pub waiters: Mutex<Vec<Arc<Task>>>,
    pub alive: AtomicUsize,
    pub torn_down: AtomicBool,
    pub heap_top: AtomicU64,
}
impl Process {
    pub fn new(id: u64, name: &str, aspace: AddressSpace) -> Self {
        Process {
            id,
            name: String::from(name),
            pml4: aspace.pml4,
            aspace: Mutex::new(aspace),
            mailbox: Mutex::new(VecDeque::new()),
            waiters: Mutex::new(Vec::new()),
            alive: AtomicUsize::new(0),
            torn_down: AtomicBool::new(false),
            heap_top: AtomicU64::new(crate::user::USER_HEAP_BASE),
        }
    }
    pub fn switch(&self) {
        let a = self.pml4.start_address().as_u64();
        let t = crate::memory::tag_of(a);
        if t != crate::memory::T_PML4 && t != crate::memory::T_KERN {
            static N: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
            if N.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 20 {
                let mut b = *b"!! CR3-BAD pid 00 pml4 0000000000000000 tag 00\r\n";
                const H: &[u8; 16] = b"0123456789abcdef";
                let pid = self.id;
                b[16] = b'0' + (pid % 10) as u8;
                b[15] = b'0' + ((pid / 10) % 10) as u8;
                for i in 0..16 {
                    b[23 + i] = H[((a >> (4 * (15 - i))) & 0xF) as usize];
                }
                b[45] = b'0' + t % 10;
                b[44] = b'0' + t / 10;
                crate::serial::raw_com1(&b);
            }
        }
        unsafe { Cr3::write(self.pml4, Cr3Flags::empty()) };
    }
}
#[repr(C, align(64))]
pub struct SwitchFrame {
    pub fx: [u8; 1152],
    pub rsp: u64,
}
#[no_mangle]
static mut PAPARACI_FX_ONLY: u8 = 1;
#[no_mangle]
static mut PAPARACI_XMASK: u32 = 0x3;
pub fn fx_only() -> bool {
    unsafe { core::ptr::addr_of!(PAPARACI_FX_ONLY).read_volatile() != 0 }
}
pub fn set_fx_only(v: u8) {
    unsafe { core::ptr::addr_of_mut!(PAPARACI_FX_ONLY).write_volatile(v) };
}
pub fn set_xmask(v: u32) {
    unsafe { core::ptr::addr_of_mut!(PAPARACI_XMASK).write_volatile(v) };
}
global_asm!(
    ".section .text.__paparaci_switch, \"ax\"",
    ".p2align 4",
    ".globl __paparaci_switch",
    "__paparaci_switch:",
    "    cmp byte ptr [rip + PAPARACI_FX_ONLY], 0",
    "    jne 8f",
    "    mov eax, dword ptr [rip + PAPARACI_XMASK]",
    "    xor edx, edx",
    "    xsave64 [rdi]",
    "    push rbp",
    "    push rbx",
    "    push r12",
    "    push r13",
    "    push r14",
    "    push r15",
    "    mov [rdi + 1152], rsp",
    "    mov rsp, [rsi + 1152]",
    "    pop r15",
    "    pop r14",
    "    pop r13",
    "    pop r12",
    "    pop rbx",
    "    pop rbp",
    "    mov eax, dword ptr [rip + PAPARACI_XMASK]",
    "    xor edx, edx",
    "    xrstor64 [rsi]",
    "    ret",
    "8:",
    "    fxsave64 [rdi]",
    "    push rbp",
    "    push rbx",
    "    push r12",
    "    push r13",
    "    push r14",
    "    push r15",
    "    mov [rdi + 1152], rsp",
    "    mov rsp, [rsi + 1152]",
    "    pop r15",
    "    pop r14",
    "    pop r13",
    "    pop r12",
    "    pop rbx",
    "    pop rbp",
    "    fxrstor64 [rsi]",
    "    ret",
);
unsafe extern "C" {
    fn __paparaci_switch(prev: *mut SwitchFrame, next: *const SwitchFrame);
}
unsafe fn save_current(area: &mut [u8; 1152]) {
    let ptr = area.as_mut_ptr();
    if fx_only() {
        asm!("fxsave64 [{}]", in(reg) ptr, options(nostack));
    } else {
        asm!(
            "mov eax, dword ptr [rip + PAPARACI_XMASK]",
            "xor edx, edx",
            "xsave64 [rsi]",
            in("rsi") ptr,
            lateout("eax") _,
            lateout("edx") _,
            options(nostack)
        );
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Ready,
    Running,
    Blocked,
    Finished,
}
#[derive(Debug, Clone, Copy)]
pub struct BlockedRecv {
    pub src: u64,
    pub buf: u64,
    pub max: u64,
}
type Payload = Box<dyn FnOnce() + Send>;
struct KStack {
    ptr: *mut u8,
}
unsafe impl Send for KStack {}
impl KStack {
    fn new() -> Option<Self> {
        let layout = alloc::alloc::Layout::from_size_align(KSTACK_SIZE, 16).ok()?;
        let ptr = unsafe { alloc::alloc::alloc(layout) };
        if ptr.is_null() {
            return None;
        }
        Some(KStack { ptr })
    }
    fn top(&self) -> VirtAddr {
        VirtAddr::new(self.ptr as u64 + KSTACK_SIZE as u64)
    }
}
impl Drop for KStack {
    fn drop(&mut self) {
        let layout = alloc::alloc::Layout::from_size_align(KSTACK_SIZE, 16).unwrap();
        unsafe { alloc::alloc::dealloc(self.ptr, layout) };
    }
}
pub struct TaskInner {
    pub ctx: SwitchFrame,
    pub state: TaskState,
    pub exit_code: i64,
    pub user_rsp_saved: u64,
    pub wake_ret: u64,
    pub blocked: Option<BlockedRecv>,
    payload: Option<Payload>,
}
pub struct Task {
    pub id: u64,
    pub name: &'static str,
    pub proc: Arc<Process>,
    pub user_entry: u64,
    pub user_rsp0: u64,
    pub user_arg: u64,
    kstack: KStack,
    inner: UnsafeCell<TaskInner>,
}
unsafe impl Send for Task {}
unsafe impl Sync for Task {}
impl Task {
    fn new(name: &'static str, proc: Arc<Process>) -> Option<Self> {
        let kstack = KStack::new()?;
        Some(Task {
            id: 0,
            name,
            proc,
            user_entry: 0,
            user_rsp0: 0,
            user_arg: 0,
            kstack,
            inner: UnsafeCell::new(TaskInner {
                ctx: SwitchFrame {
                    fx: [0; 1152],
                    rsp: 0,
                },
                state: TaskState::Ready,
                exit_code: 0,
                user_rsp_saved: 0,
                wake_ret: 0,
                blocked: None,
                payload: None,
            }),
        })
    }
    #[allow(clippy::mut_from_ref)]
    pub fn inner(&self) -> &mut TaskInner {
        unsafe { &mut *self.inner.get() }
    }
    pub fn kstack_top(&self) -> VirtAddr {
        self.kstack.top()
    }
    fn arm(&mut self, entry: usize) {
        unsafe { save_current(&mut self.inner.get_mut().ctx.fx) };
        let base = self.kstack.top().as_u64() - 8 * 8;
        let slots = base as *mut u64;
        unsafe {
            for i in 0..6 {
                slots.add(i).write_volatile(0);
            }
            slots.add(6).write_volatile(entry as u64);
        }
        self.inner.get_mut().ctx.rsp = base;
    }
    pub fn boot_current(name: &'static str, proc: Arc<Process>) -> Self {
        let mut task = Task::new(name, proc).expect("task alloc failed");
        unsafe { save_current(&mut task.inner.get_mut().ctx.fx) };
        task
    }
    pub fn kernel_thread(name: &'static str, proc: Arc<Process>, f: Payload) -> Self {
        let mut task = Task::new(name, proc).expect("task alloc failed");
        task.arm(kernel_task_entry as unsafe extern "C" fn() -> ! as usize);
        task.inner.get_mut().payload = Some(f);
        task
    }
    pub fn user_process(
        name: &'static str,
        proc: Arc<Process>,
        entry: VirtAddr,
        stack_top: VirtAddr,
        arg: u64,
    ) -> Self {
        let mut task = Task::new(name, proc).expect("task alloc failed");
        task.arm(user_task_entry as unsafe extern "C" fn() -> ! as usize);
        task.user_entry = entry.as_u64();
        task.user_rsp0 = stack_top.as_u64();
        task.user_arg = arg;
        task
    }
    pub(crate) fn take_payload(&self) -> Option<Payload> {
        self.inner().payload.take()
    }
    pub(crate) fn switch_from(&self, next: &Task) {
        unsafe { __paparaci_switch(&mut (*self.inner.get()).ctx, &(*next.inner.get()).ctx) };
    }
    pub(crate) fn switch_into(&self) {
        static mut DUMMY: SwitchFrame = SwitchFrame {
            fx: [0; 1152],
            rsp: 0,
        };
        unsafe { __paparaci_switch(core::ptr::addr_of_mut!(DUMMY), &(*self.inner.get()).ctx) };
    }
}
pub extern "C" fn kernel_task_entry() -> ! {
    x86_64::instructions::interrupts::enable();
    let task = crate::sched::current().expect("kernel entry without current");
    let payload = task.take_payload().expect("kernel task without payload");
    payload();
    crate::sched::exit_current(0);
}
pub extern "C" fn user_task_entry() -> ! {
    let task = crate::sched::current().expect("user entry without current");
    let entry = task.user_entry;
    let rsp = task.user_rsp0;
    let arg = task.user_arg;
    unsafe { crate::user::enter_ring3(VirtAddr::new(entry), VirtAddr::new(rsp), arg) };
}
