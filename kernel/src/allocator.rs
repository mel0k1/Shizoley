use crate::memory;
use alloc::alloc::{GlobalAlloc, Layout};
use spin::Mutex;
use x86_64::structures::paging::mapper::MapToError;
use x86_64::structures::paging::{Mapper, Page, PageTableFlags, Size4KiB};
use x86_64::VirtAddr;
pub const HEAP_START: u64 = 0xFFFF_FA00_0000_0000;
pub const HEAP_SIZE: u64 = 2 * 1024 * 1024;
const HEADER: usize = 16;
const MIN_BLOCK: usize = core::mem::size_of::<FreeBlock>();
struct FreeBlock {
    size: usize,
    next: *mut FreeBlock,
}
pub struct FreeListAllocator {
    head: *mut FreeBlock,
}
unsafe impl Send for FreeListAllocator {}
impl FreeListAllocator {
    pub const fn new() -> Self {
        FreeListAllocator {
            head: core::ptr::null_mut(),
        }
    }
    pub unsafe fn init(&mut self, heap_start: usize, heap_size: usize) {
        let first = heap_start as *mut FreeBlock;
        (*first).size = heap_size;
        (*first).next = core::ptr::null_mut();
        self.head = first;
    }
    unsafe fn alloc_layout(&mut self, layout: Layout) -> Result<*mut u8, ()> {
        if self.head.is_null() {
            return Err(());
        }
        let align = layout.align().max(HEADER);
        let usable = layout.size().div_ceil(HEADER) * HEADER;
        let mut prev: *mut FreeBlock = core::ptr::null_mut();
        let mut cur = self.head;
        while !cur.is_null() {
            let block = &mut *cur;
            let block_addr = cur as usize;
            let block_size = block.size;
            let block_end = block_addr + block_size;
            let ret = align_up(block_addr + HEADER, align);
            let end = match ret.checked_add(usable) {
                Some(end) => end,
                None => return Err(()),
            };
            if end <= block_end {
                let next = block.next;
                if prev.is_null() {
                    self.head = next;
                } else {
                    (*prev).next = next;
                }
                let remainder = block_end - end;
                let total = if remainder >= MIN_BLOCK {
                    self.insert_free(end, remainder);
                    end - block_addr
                } else {
                    block_size
                };
                let header_addr = ret - HEADER;
                let gap = header_addr - block_addr;
                let header = header_addr as *mut [usize; 2];
                (*header)[0] = total;
                (*header)[1] = gap;
                return Ok(ret as *mut u8);
            }
            prev = cur;
            cur = block.next;
        }
        Err(())
    }
    unsafe fn dealloc_layout(&mut self, ptr: *mut u8) {
        let header_addr = ptr as usize - HEADER;
        let header = header_addr as *const [usize; 2];
        let total = (*header)[0];
        let gap = (*header)[1];
        self.insert_free(header_addr - gap, total);
    }
    unsafe fn insert_free(&mut self, addr: usize, size: usize) {
        let mut prev: *mut FreeBlock = core::ptr::null_mut();
        let mut cur = self.head;
        while !cur.is_null() && (cur as usize) < addr {
            prev = cur;
            cur = (*cur).next;
        }
        let mut size = size;
        if !cur.is_null() && addr + size == cur as usize {
            size += (*cur).size;
            cur = (*cur).next;
        }
        if !prev.is_null() && (prev as usize) + (*prev).size == addr {
            (*prev).size += size;
            (*prev).next = cur;
        } else {
            let block = addr as *mut FreeBlock;
            (*block).size = size;
            (*block).next = cur;
            if prev.is_null() {
                self.head = block;
            } else {
                (*prev).next = block;
            }
        }
    }
}
fn align_up(addr: usize, align: usize) -> usize {
    (addr + align - 1) & !(align - 1)
}
pub struct Locked<A> {
    inner: Mutex<A>,
}
impl<A> Locked<A> {
    pub const fn new(inner: A) -> Self {
        Locked {
            inner: Mutex::new(inner),
        }
    }
    fn lock(&self) -> spin::MutexGuard<'_, A> {
        self.inner.lock()
    }
}
unsafe impl GlobalAlloc for Locked<FreeListAllocator> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.lock().alloc_layout(layout).unwrap_or_default()
    }
    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        self.lock().dealloc_layout(ptr)
    }
}
#[global_allocator]
static ALLOCATOR: Locked<FreeListAllocator> = Locked::new(FreeListAllocator::new());
pub fn init(mapper: &mut impl Mapper<Size4KiB>) -> Result<(), MapToError<Size4KiB>> {
    let start = VirtAddr::new(HEAP_START);
    let first_page = Page::containing_address(start);
    let last_page = Page::containing_address(start + HEAP_SIZE - 1u64);
    let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
    for page in Page::range_inclusive(first_page, last_page) {
        memory::set_atag(memory::T_HEAP);
        let frame = memory::alloc_frame().ok_or(MapToError::FrameAllocationFailed)?;
        unsafe {
            mapper
                .map_to(page, frame, flags, &mut memory::GlobalFrames)?
                .flush()
        };
    }
    unsafe {
        ALLOCATOR
            .lock()
            .init(HEAP_START as usize, HEAP_SIZE as usize)
    };
    Ok(())
}
