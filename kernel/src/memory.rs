use alloc::vec::Vec;
use bootloader::bootinfo::{BootInfo, MemoryMap, MemoryRegionType};
use core::sync::atomic::{AtomicU64, Ordering};
use spin::{Mutex, Once};
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::page_table::PageTableEntry;
use x86_64::structures::paging::{
    FrameAllocator, Mapper, OffsetPageTable, PageTable, PageTableFlags, PhysFrame, Size4KiB,
};
use x86_64::{PhysAddr, VirtAddr};
pub static PHYS_OFFSET: Once<u64> = Once::new();
pub static KERNEL_PML4: Once<PhysFrame<Size4KiB>> = Once::new();
const BITMAP_WORDS: usize = 2048;
const FRAME_SIZE: u64 = 4096;
// bitmap allocator, one bit per 4 KiB frame
struct BitmapFrames {
    base: u64,
    bits: Bits,
    cursor: usize,
}
// static 512 MiB window at boot, heap-grown once the allocator is up
#[allow(clippy::large_enum_variant)]
enum Bits {
    Static([u64; BITMAP_WORDS]),
    Grown(Vec<u64>),
}
impl Bits {
    fn slice(&self) -> &[u64] {
        match self {
            Bits::Static(a) => a.as_slice(),
            Bits::Grown(v) => v.as_slice(),
        }
    }
    fn slice_mut(&mut self) -> &mut [u64] {
        match self {
            Bits::Static(a) => a.as_mut_slice(),
            Bits::Grown(v) => v.as_mut_slice(),
        }
    }
    fn bit_len(&self) -> u64 {
        (self.slice().len() * 64) as u64
    }
}
impl BitmapFrames {
    fn new(base_frame: u64) -> Self {
        BitmapFrames {
            base: base_frame,
            bits: Bits::Static([0u64; BITMAP_WORDS]),
            cursor: 0,
        }
    }
    fn total_bits(&self) -> u64 {
        self.bits.bit_len()
    }
    fn mark_used(&mut self, frame_no: u64) {
        let Some(idx) = frame_no.checked_sub(self.base / FRAME_SIZE) else {
            return;
        };
        if idx >= self.total_bits() {
            return;
        }
        self.bits.slice_mut()[idx as usize / 64] |= 1 << (idx % 64);
    }
    fn mark_free(&mut self, frame_no: u64) {
        let Some(idx) = frame_no.checked_sub(self.base / FRAME_SIZE) else {
            return;
        };
        if idx >= self.total_bits() {
            return;
        }
        self.bits.slice_mut()[idx as usize / 64] &= !(1 << (idx % 64));
    }
    fn alloc(&mut self) -> Option<PhysFrame<Size4KiB>> {
        let total = self.total_bits() as usize;
        let words = self.bits.slice().len();
        let start_word = self.cursor / 64;
        for w_off in 0..words {
            let word_idx = (start_word + w_off) % words;
            let base_bit = if w_off == 0 { self.cursor % 64 } else { 0 };
            let w = self.bits.slice()[word_idx] | ((1u64 << base_bit) - 1);
            if w == u64::MAX {
                continue;
            }
            let first = w.trailing_ones();
            let i = word_idx * 64 + first as usize;
            self.bits.slice_mut()[word_idx] |= 1 << first;
            self.cursor = (i + 1) % total;
            let addr = (self.base / FRAME_SIZE + i as u64) * FRAME_SIZE;
            return Some(PhysFrame::containing_address(PhysAddr::new(addr)));
        }
        None
    }
    fn alloc_run(&mut self, count: u64, align: u64) -> Option<Vec<PhysFrame<Size4KiB>>> {
        if count == 0 || align == 0 || !align.is_multiple_of(FRAME_SIZE) {
            return None;
        }
        let total = self.total_bits();
        let first_fno = self.base / FRAME_SIZE;
        let step = (align / FRAME_SIZE).max(1);
        let off0 = (step - (first_fno % step)) % step;
        let mut cand = off0;
        while cand < total {
            if cand + count <= total && self.range_free(cand as usize, count as usize) {
                let mut v = Vec::new();
                for k in 0..count {
                    let i = (cand + k) as usize;
                    self.bits.slice_mut()[i / 64] |= 1 << (i % 64);
                    let addr = (first_fno + cand + k) * FRAME_SIZE;
                    v.push(PhysFrame::containing_address(PhysAddr::new(addr)));
                }
                self.cursor = ((cand + count) % total) as usize;
                return Some(v);
            }
            cand += step;
        }
        None
    }
    // word-level scan: any occupied bit in [from, from+count)
    fn range_free(&self, from: usize, count: usize) -> bool {
        let bits = self.bits.slice();
        let end = from + count;
        let mut i = from;
        while i < end {
            let off = i % 64;
            let run = core::cmp::min(64 - off, end - i);
            let w = bits[i / 64] | ((1u64 << off) - 1);
            let mask = if run == 64 {
                u64::MAX
            } else {
                (1u64 << run) - 1
            };
            if w & mask != 0 {
                return false;
            }
            i += run;
        }
        true
    }
    fn free(&mut self, frame: PhysFrame<Size4KiB>) -> bool {
        let frame_no = frame.start_address().as_u64() / FRAME_SIZE;
        let idx = match frame_no.checked_sub(self.base / FRAME_SIZE) {
            Some(i) if i < self.total_bits() => i as usize,
            _ => return false,
        };
        if self.bits.slice()[idx / 64] & (1 << (idx % 64)) == 0 {
            return false;
        }
        self.bits.slice_mut()[idx / 64] &= !(1 << (idx % 64));
        true
    }
}
static FRAMES: Mutex<Option<BitmapFrames>> = Mutex::new(None);
// usable ranges (frame numbers, end exclusive) seen at boot, replayed at extend
struct RangeList {
    ranges: [(u64, u64); 32],
    len: usize,
}
static USABLE: Mutex<RangeList> = Mutex::new(RangeList {
    ranges: [(0, 0); 32],
    len: 0,
});
static MAX_USABLE_FRAME: AtomicU64 = AtomicU64::new(0);
// after the heap exists, cover usable ram beyond the static 512 MiB window
pub fn extend_bitmap() {
    let max_frame = MAX_USABLE_FRAME.load(Ordering::Acquire);
    let mut guard = FRAMES.lock();
    let Some(bm) = guard.as_mut() else {
        return;
    };
    let first_fno = bm.base / FRAME_SIZE;
    let covered = bm.total_bits();
    if max_frame <= first_fno + covered {
        return;
    }
    let words = ((max_frame - first_fno) as usize).div_ceil(64);
    let mut grown = Vec::with_capacity(words);
    grown.extend_from_slice(bm.bits.slice());
    grown.resize(words, 0);
    let mut freed = 0u64;
    let ul = USABLE.lock();
    for (start, end) in ul.ranges.iter().take(ul.len) {
        let lo = (*start).max(first_fno + covered);
        if lo >= *end {
            continue;
        }
        for f in lo..*end {
            let idx = (f - first_fno) as usize;
            grown[idx / 64] &= !(1 << (idx % 64));
            freed += 1;
        }
    }
    bm.bits = Bits::Grown(grown);
    let mib = freed * FRAME_SIZE / (1024 * 1024);
    crate::serial_println!(
        "[memory] bitmap grown: +{} MiB usable beyond the 512 MiB window",
        mib
    );
}
pub fn init(boot_info: &'static BootInfo) -> OffsetPageTable<'static> {
    let phys_offset = boot_info.physical_memory_offset;
    PHYS_OFFSET.call_once(|| phys_offset);
    KERNEL_PML4.call_once(|| Cr3::read().0);
    let mapper = unsafe {
        OffsetPageTable::new(
            active_pml4(VirtAddr::new(phys_offset)),
            VirtAddr::new(phys_offset),
        )
    };
    init_bitmap(&boot_info.memory_map);
    mapper
}
pub fn init_pat() {
    use x86_64::registers::model_specific::Msr;
    unsafe { Msr::new(0x277).write(0x0107_0406_0007_0406) };
    serial_log("[pat] wb wt uc- uc wb wt uc- wc");
}
fn init_bitmap(map: &MemoryMap) {
    let mut min_frame = u64::MAX;
    let mut max_frame = 0u64;
    for region in map.iter() {
        if region.region_type != MemoryRegionType::Usable {
            continue;
        }
        min_frame = min_frame.min(region.range.start_frame_number);
        max_frame = max_frame.max(region.range.end_frame_number);
    }
    if min_frame == u64::MAX {
        panic!("no usable memory regions");
    }
    MAX_USABLE_FRAME.store(max_frame, Ordering::Release);
    {
        let mut ul = USABLE.lock();
        for region in map.iter() {
            if region.region_type != MemoryRegionType::Usable || ul.len == ul.ranges.len() {
                continue;
            }
            let n = ul.len;
            ul.ranges[n] = (
                region.range.start_frame_number,
                region.range.end_frame_number,
            );
            ul.len = n + 1;
        }
    }
    let covered = BITMAP_WORDS as u64 * 64;
    if max_frame - min_frame > covered {
        serial_log("[memory] ram beyond bitmap limit stays unused");
        max_frame = min_frame + covered;
    }
    let mut bm = BitmapFrames::new(min_frame * FRAME_SIZE);
    for region in map.iter() {
        if region.region_type != MemoryRegionType::Usable {
            continue;
        }
        let start = region.range.start_frame_number;
        let end = region.range.end_frame_number.min(max_frame);
        for f in start..end {
            bm.mark_free(f);
        }
    }
    unsafe {
        let root: &PageTable =
            &*(phys_to_virt(KERNEL_PML4.get().unwrap().start_address()).as_ptr());
        bm.mark_used(KERNEL_PML4.get().unwrap().start_address().as_u64() / FRAME_SIZE);
        for i in 0..512 {
            let e = &root[i];
            if !e.flags().contains(PageTableFlags::PRESENT) {
                continue;
            }
            // depth 3: pml4->pdpt->pd->pt->leaf; physmap stops at its 2m leaves
            protect_subtree(&mut bm, e, 3);
        }
    }
    *FRAMES.lock() = Some(bm);
}
unsafe fn protect_subtree(bm: &mut BitmapFrames, entry: &PageTableEntry, depth: u8) {
    if !entry.flags().contains(PageTableFlags::PRESENT) {
        return;
    }
    bm.mark_used(entry.addr().as_u64() / FRAME_SIZE);
    if depth == 0 || entry.flags().contains(PageTableFlags::HUGE_PAGE) {
        return;
    }
    let table: &PageTable = &*(phys_to_virt(entry.addr()).as_ptr());
    for i in 0..512 {
        protect_subtree(bm, &table[i], depth - 1);
    }
}
fn serial_log(s: &str) {
    crate::serial_println!("{}", s);
}
pub unsafe fn active_pml4(physical_memory_offset: VirtAddr) -> &'static mut PageTable {
    let (level_4_table_frame, _) = Cr3::read();
    let phys = level_4_table_frame.start_address();
    let virt = physical_memory_offset + phys.as_u64();
    unsafe { &mut *(virt.as_mut_ptr()) }
}
pub fn phys_offset() -> VirtAddr {
    VirtAddr::new(*PHYS_OFFSET.get().expect("phys offset not set"))
}
pub fn phys_to_virt(phys: PhysAddr) -> VirtAddr {
    phys_offset() + phys.as_u64()
}
const MMIO_BASE: u64 = 0xFFFF_E000_0000_0000;
static NEXT_MMIO: AtomicU64 = AtomicU64::new(MMIO_BASE);
pub fn map_mmio(phys: u64, pages: u64) -> VirtAddr {
    let off = phys % 4096;
    let base = phys - off;
    let total = (off + pages * 4096).div_ceil(4096);
    let start = NEXT_MMIO.fetch_add(total * 4096, Ordering::AcqRel);
    let kernel_root = KERNEL_PML4.get().copied().expect("kernel pml4 not set");
    let root_virt = phys_to_virt(kernel_root.start_address());
    let mut mapper =
        unsafe { OffsetPageTable::new(&mut *(root_virt.as_mut_ptr::<PageTable>()), phys_offset()) };
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::NO_EXECUTE
        | PageTableFlags::NO_CACHE;
    for i in 0..total {
        let page = x86_64::structures::paging::Page::<Size4KiB>::containing_address(VirtAddr::new(
            start + i * 4096,
        ));
        let frame = PhysFrame::containing_address(PhysAddr::new(base + i * 4096));
        match unsafe { mapper.map_to(page, frame, flags, &mut GlobalFrames) } {
            Ok(flush) => flush.flush(),
            Err(x86_64::structures::paging::mapper::MapToError::PageAlreadyMapped(_)) => {}
            Err(e) => panic!("map_mmio {:#x}: {:?}", phys, e),
        }
    }
    VirtAddr::new(start + off)
}
pub struct GlobalFrames;
unsafe impl FrameAllocator<Size4KiB> for GlobalFrames {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        alloc_frame()
    }
}
pub fn alloc_frame() -> Option<PhysFrame<Size4KiB>> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut guard = FRAMES.lock();
        guard.as_mut()?.alloc()
    })
}
pub fn alloc_frames_aligned(count: u64, align: u64) -> Option<Vec<PhysFrame<Size4KiB>>> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut guard = FRAMES.lock();
        guard.as_mut()?.alloc_run(count, align)
    })
}
pub fn dealloc_frame(frame: PhysFrame<Size4KiB>) -> bool {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut guard = FRAMES.lock();
        match guard.as_mut() {
            Some(bm) => bm.free(frame),
            None => false,
        }
    })
}
pub fn frames_used() -> u64 {
    let guard = x86_64::instructions::interrupts::without_interrupts(|| FRAMES.lock());
    let Some(bm) = guard.as_ref() else {
        return 0;
    };
    bm.bits.slice().iter().map(|w| w.count_ones() as u64).sum()
}
