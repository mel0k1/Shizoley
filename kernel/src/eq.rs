use crate::caps;
use crate::memory;
use crate::serial_println;
use crate::task::{Process, Task, TaskState, USER_LIMIT};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;
use x86_64::instructions::interrupts;
use x86_64::structures::paging::{Page, PageTableFlags, PhysFrame, Size4KiB};
use x86_64::VirtAddr;
// chunks live in user memory: kernel produces, consumer returns via the progress word
pub const EQ_MAGIC: u32 = 0x5A48_5632;
pub const EQ_FULL: u32 = 0x8000_0000;
pub const EQ_HDR: u64 = 48;
pub const EQ_ELEM_HDR: usize = 16;
pub const EQ_MAX_PAYLOAD: usize = 2048;
pub const NOTIFY_EVENT: u32 = 1;
pub const NOTIFY_ALERT: u32 = 2;
pub const NOTIFY_ERROR: u32 = 4;
pub const E_DROP: u32 = 1;
pub const E_CLOSED: u32 = 2;
pub const E_PROTO: u32 = 3;
pub const OP_KERNEL_EVENT: u32 = 1;
pub const OP_BOOT: u32 = 2;
pub const OP_ZMSG: u32 = 4;
pub const OP_TICK: u32 = 5;
struct EqProd {
    seq: u64,
    woff: u32,
}
struct Eq {
    owner: Arc<Process>,
    base: u64,
    size: u64,
    chunk_size: u32,
    nchunks: u32,
    prod: Mutex<EqProd>,
    drivers: Mutex<Vec<Arc<Task>>>,
    producers: Mutex<Vec<Arc<Task>>>,
}
static EQS: Mutex<Vec<(u64, Arc<Eq>)>> = Mutex::new(Vec::new());
static NEXT_QID: Mutex<u64> = Mutex::new(1);
static SINK_QID: Mutex<u64> = Mutex::new(0);
static TSINK_QID: Mutex<u64> = Mutex::new(0);
static TIMER_DEADLINE: AtomicU64 = AtomicU64::new(0);
fn find(qid: u64) -> Option<Arc<Eq>> {
    EQS.lock()
        .iter()
        .find(|(id, _)| *id == qid)
        .map(|(_, eq)| eq.clone())
}
fn try_find(qid: u64) -> Option<Arc<Eq>> {
    let reg = EQS.try_lock()?;
    reg.iter()
        .find(|(id, _)| *id == qid)
        .map(|(_, eq)| eq.clone())
}
fn rd32(proc: &Process, base: u64, off: u64) -> Option<u32> {
    let mut b = [0u8; 4];
    if !proc.aspace.lock().read_bytes(base + off, &mut b) {
        return None;
    }
    Some(u32::from_le_bytes(b))
}
fn rd64(proc: &Process, base: u64, off: u64) -> Option<u64> {
    let mut b = [0u8; 8];
    if !proc.aspace.lock().read_bytes(base + off, &mut b) {
        return None;
    }
    Some(u64::from_le_bytes(b))
}
fn wr32(proc: &Process, base: u64, off: u64, v: u32) -> bool {
    proc.aspace.lock().write_bytes(base + off, &v.to_le_bytes())
}
fn wr64(proc: &Process, base: u64, off: u64, v: u64) -> bool {
    proc.aspace.lock().write_bytes(base + off, &v.to_le_bytes())
}
fn doorbell(eq: &Eq) {
    let cur = rd32(&eq.owner, eq.base, 12).unwrap_or(0);
    let _ = wr32(&eq.owner, eq.base, 12, cur | NOTIFY_EVENT);
}
fn raise_error(eq: &Eq, code: u32) {
    if rd32(&eq.owner, eq.base, 32).unwrap_or(E_DROP) == 0 {
        let _ = wr32(&eq.owner, eq.base, 32, code);
    }
    let cnt = rd32(&eq.owner, eq.base, 36).unwrap_or(0);
    let _ = wr32(&eq.owner, eq.base, 36, cnt.wrapping_add(1));
    let n = rd32(&eq.owner, eq.base, 12).unwrap_or(0);
    let _ = wr32(&eq.owner, eq.base, 12, n | NOTIFY_ERROR);
}
fn wake_drivers(eq: &Eq) {
    let list: Vec<Arc<Task>> = core::mem::take(&mut *eq.drivers.lock());
    for t in list {
        crate::sched::wake_parked(&t, 1);
    }
}
fn wake_producers(eq: &Eq) {
    let list: Vec<Arc<Task>> = core::mem::take(&mut *eq.producers.lock());
    for t in list {
        crate::sched::wake_parked(&t, 1);
    }
}
pub fn setup(base: u64, size: u64) -> i64 {
    if base < 0x1000 || base.checked_add(size).is_none_or(|end| end > USER_LIMIT) {
        return -1;
    }
    let cur = match crate::sched::current() {
        Some(c) => c,
        None => return -1,
    };
    let mut rd = [0u8; 12];
    if crate::uar::copy_from_user(base, &mut rd) != 0 {
        return -1;
    }
    let magic = u32::from_le_bytes([rd[0], rd[1], rd[2], rd[3]]);
    let chunk_size = u32::from_le_bytes([rd[4], rd[5], rd[6], rd[7]]);
    let nchunks = u32::from_le_bytes([rd[8], rd[9], rd[10], rd[11]]);
    if magic != EQ_MAGIC || nchunks == 0 || nchunks > 64 || chunk_size < 64 || chunk_size % 8 != 0 {
        return -1;
    }
    if size < EQ_HDR + nchunks as u64 * chunk_size as u64 {
        return -1;
    }
    let proc = &cur.proc;
    let mut clash: Option<u64> = None;
    {
        let reg = EQS.lock();
        for (_, e) in reg.iter() {
            if e.owner.id != cur.proc.id {
                continue;
            }
            if base < e.base + e.size && e.base < base + size {
                clash = Some(find_qid(&reg, e));
                break;
            }
        }
    }
    if clash.is_some() {
        serial_println!(
            "[eq] setup refused: range {:#x}..{:#x} overlaps queue {}",
            base,
            base + size,
            clash.unwrap_or(0)
        );
        return -1;
    }
    if !wr32(proc, base, 12, 0)
        || !wr64(proc, base, 16, 0)
        || !wr64(proc, base, 24, 0)
        || !wr32(proc, base, 32, 0)
        || !wr32(proc, base, 36, 0)
        || !wr64(proc, base, 40, 0)
    {
        return -1;
    }
    for i in 0..nchunks {
        let off = EQ_HDR + i as u64 * chunk_size as u64;
        if !wr32(proc, base, off, 0) || !wr32(proc, base, off + 4, 0) {
            return -1;
        }
    }
    let eq = Arc::new(Eq {
        owner: cur.proc.clone(),
        base,
        size,
        chunk_size,
        nchunks,
        prod: Mutex::new(EqProd { seq: 0, woff: 0 }),
        drivers: Mutex::new(Vec::new()),
        producers: Mutex::new(Vec::new()),
    });
    let mut reg = EQS.lock();
    for (_, e) in reg.iter() {
        if e.owner.id != cur.proc.id {
            continue;
        }
        if base < e.base + e.size && e.base < base + size {
            clash = Some(find_qid(&reg, e));
            drop(reg);
            serial_println!(
                "[eq] setup refused: range {:#x}..{:#x} overlaps queue {}",
                base,
                base + size,
                clash.unwrap_or(0)
            );
            return -1;
        }
    }
    let mut nid = NEXT_QID.lock();
    let qid = *nid;
    *nid += 1;
    drop(nid);
    reg.push((qid, eq));
    drop(reg);
    let root = caps::install_root(caps::Obj::eq(qid), cur.proc.id);
    serial_println!(
        "[eq] queue {} registered: pid {} base {:#x} chunk {} x {} root {:#x}",
        qid,
        cur.proc.id,
        base,
        chunk_size,
        nchunks,
        root
    );
    root as i64
}
fn resolve(token: u64, pid: u64, need: u32, what: &str) -> Option<u64> {
    match caps::lookup(token, pid, caps::K_EQ, need) {
        Some(obj) => Some(obj.id),
        None => {
            serial_println!(
                "[eq] {} denied: pid {} holds no capability {:#x} (need {:#x})",
                what,
                pid,
                token,
                need
            );
            None
        }
    }
}
pub fn resolve_qid(token: u64, pid: u64) -> Option<u64> {
    let qid = resolve(token, pid, caps::QLISTEN, "netd attach")?;
    let eq = find(qid)?;
    (eq.owner.id == pid).then_some(qid)
}
fn find_qid(reg: &[(u64, Arc<Eq>)], eq: &Arc<Eq>) -> u64 {
    reg.iter()
        .find(|(_, e)| Arc::ptr_eq(e, eq))
        .map(|(id, _)| *id)
        .unwrap_or(0)
}
pub fn post(handle: u64, opcode: u32, buf: u64, len: u64) -> i64 {
    if len as usize > EQ_MAX_PAYLOAD {
        return -1;
    }
    let cur = match crate::sched::current() {
        Some(c) => c,
        None => return -1,
    };
    let qid = match resolve(handle, cur.proc.id, caps::QPOST, "post") {
        Some(q) => q,
        None => return -1,
    };
    let mut payload = vec![0u8; len as usize];
    if crate::uar::copy_from_user(buf, &mut payload) != 0 {
        return -1;
    }
    post_bytes(qid, opcode, &payload)
}
fn post_bytes(qid: u64, opcode: u32, payload: &[u8]) -> i64 {
    let cur = match crate::sched::current() {
        Some(c) => c,
        None => return -1,
    };
    let eq = match find(qid) {
        Some(e) => e,
        None => return -1,
    };
    let elem_len = (EQ_ELEM_HDR + payload.len() + 7) & !7usize;
    if elem_len as u32 > eq.chunk_size - 8 {
        return -1;
    }
    let mut elem = vec![0u8; elem_len];
    elem[0..4].copy_from_slice(&(elem_len as u32).to_le_bytes());
    elem[4..8].copy_from_slice(&opcode.to_le_bytes());
    elem[8..16].copy_from_slice(&cur.proc.id.to_le_bytes());
    elem[EQ_ELEM_HDR..EQ_ELEM_HDR + payload.len()].copy_from_slice(payload);
    interrupts::without_interrupts(|| loop {
        if find(qid).is_none() {
            return -1;
        }
        let cons = rd64(&eq.owner, eq.base, 24).unwrap_or(0);
        let mut prod = eq.prod.lock();
        if prod.seq < cons {
            serial_println!(
                "[eq] seq/cons skew: seq {} cons {} — clamping",
                prod.seq,
                cons
            );
            prod.seq = cons;
        }
        if prod.seq - cons >= eq.nchunks as u64 {
            drop(prod);
            {
                let t = cur.inner();
                t.user_rsp_saved = crate::syscall::saved_user_rsp();
                t.state = TaskState::Blocked;
            }
            eq.producers.lock().push(cur.clone());
            if !crate::sched::switch_away_parked() {
                cur.inner().state = TaskState::Running;
                eq.producers.lock().retain(|t| !Arc::ptr_eq(t, &cur));
                return -1;
            }
            continue;
        }
        let chunk_idx = (prod.seq % eq.nchunks as u64) as u32;
        let chunk = eq.base + EQ_HDR + chunk_idx as u64 * eq.chunk_size as u64;
        let data_cap = eq.chunk_size - 8;
        // fresh lap: clear the FULL marker before writing elements
        if prod.woff == 0 && !wr32(&eq.owner, eq.base, chunk - eq.base + 4, 0) {
            raise_error(&eq, E_PROTO);
            return -1;
        }
        if prod.woff + elem_len as u32 <= data_cap {
            let dst = chunk + 8 + prod.woff as u64;
            if !eq.owner.aspace.lock().write_bytes(dst, &elem) {
                raise_error(&eq, E_PROTO);
                return -1;
            }
            prod.woff += elem_len as u32;
            if !wr32(&eq.owner, eq.base, chunk - eq.base + 4, prod.woff) {
                raise_error(&eq, E_PROTO);
                return -1;
            }
            drop(prod);
            doorbell(&eq);
            wake_drivers(&eq);
            return 0;
        }
        if prod.woff > 0 {
            let next = ((chunk_idx as u64 + 1) % eq.nchunks as u64) as u32;
            if !wr32(&eq.owner, eq.base, chunk - eq.base, next)
                || !wr32(&eq.owner, eq.base, chunk - eq.base + 4, prod.woff | EQ_FULL)
            {
                raise_error(&eq, E_PROTO);
                return -1;
            }
            prod.seq += 1;
            prod.woff = 0;
            let _ = wr64(&eq.owner, eq.base, 16, prod.seq);
            drop(prod);
            doorbell(&eq);
            wake_drivers(&eq);
            continue;
        }
        return -1;
    })
}
pub fn post_nb(qid: u64, opcode: u32, payload: &[u8]) -> bool {
    if payload.len() > 64 {
        return false;
    }
    let Some(eq) = try_find(qid) else {
        return false;
    };
    let elem_len = EQ_ELEM_HDR + payload.len();
    if elem_len as u32 > eq.chunk_size - 8 {
        return false;
    }
    let mut elem = [0u8; EQ_ELEM_HDR + 64];
    elem[0..4].copy_from_slice(&(elem_len as u32).to_le_bytes());
    elem[4..8].copy_from_slice(&opcode.to_le_bytes());
    elem[8..16].copy_from_slice(&0u64.to_le_bytes());
    elem[EQ_ELEM_HDR..EQ_ELEM_HDR + payload.len()].copy_from_slice(payload);
    interrupts::without_interrupts(|| {
        let Some(mut prod) = eq.prod.try_lock() else {
            return false;
        };
        let Some(mut aspace) = eq.owner.aspace.try_lock() else {
            return false;
        };
        let mark_err = |aspace: &mut crate::task::AddressSpace, code: u32| {
            let mut b = [0u8; 4];
            if aspace.read_bytes(eq.base + 32, &mut b) && u32::from_le_bytes(b) == 0 {
                let _ = aspace.write_bytes(eq.base + 32, &code.to_le_bytes());
            }
            let mut b = [0u8; 4];
            if aspace.read_bytes(eq.base + 36, &mut b) {
                let c = u32::from_le_bytes(b).wrapping_add(1);
                let _ = aspace.write_bytes(eq.base + 36, &c.to_le_bytes());
            }
            let mut b = [0u8; 4];
            if aspace.read_bytes(eq.base + 12, &mut b) {
                let n = u32::from_le_bytes(b) | NOTIFY_ERROR;
                let _ = aspace.write_bytes(eq.base + 12, &n.to_le_bytes());
            }
        };
        let mut b = [0u8; 8];
        if !aspace.read_bytes(eq.base + 24, &mut b) {
            return false;
        }
        let cons = u64::from_le_bytes(b);
        if prod.seq < cons {
            prod.seq = cons;
        }
        if prod.seq - cons >= eq.nchunks as u64 {
            mark_err(&mut aspace, E_DROP);
            return false;
        }
        let mut chunk_idx = (prod.seq % eq.nchunks as u64) as u32;
        let mut chunk = eq.base + EQ_HDR + chunk_idx as u64 * eq.chunk_size as u64;
        let data_cap = eq.chunk_size - 8;
        if prod.woff > 0 && prod.woff as usize + elem_len > data_cap as usize {
            let next = ((chunk_idx as u64 + 1) % eq.nchunks as u64) as u32;
            if !aspace.write_bytes(chunk, &next.to_le_bytes()) {
                return false;
            }
            if !aspace.write_bytes(chunk + 4, &(prod.woff | EQ_FULL).to_le_bytes()) {
                return false;
            }
            prod.seq += 1;
            let _ = aspace.write_bytes(eq.base + 16, &prod.seq.to_le_bytes());
            prod.woff = 0;
            chunk_idx = (prod.seq % eq.nchunks as u64) as u32;
            chunk = eq.base + EQ_HDR + chunk_idx as u64 * eq.chunk_size as u64;
        }
        if prod.woff == 0 && !aspace.write_bytes(chunk + 4, &0u32.to_le_bytes()) {
            return false;
        }
        if !aspace.write_bytes(chunk + 8 + prod.woff as u64, &elem[..elem_len]) {
            return false;
        }
        prod.woff += elem_len as u32;
        if !aspace.write_bytes(chunk + 4, &prod.woff.to_le_bytes()) {
            return false;
        }
        let mut d = [0u8; 4];
        if aspace.read_bytes(eq.base + 12, &mut d) {
            let cur = u32::from_le_bytes(d) | 1;
            let _ = aspace.write_bytes(eq.base + 12, &cur.to_le_bytes());
        }
        drop(aspace);
        drop(prod);
        wake_drivers(&eq);
        true
    })
}
pub fn wait(handle: u64) -> i64 {
    let cur = match crate::sched::current() {
        Some(c) => c,
        None => return -1,
    };
    let qid = match resolve(handle, cur.proc.id, caps::QWAIT, "wait") {
        Some(q) => q,
        None => return -1,
    };
    let eq = match find(qid) {
        Some(e) => e,
        None => return -1,
    };
    interrupts::without_interrupts(|| {
        let bits = rd32(&eq.owner, eq.base, 12).unwrap_or(0);
        if bits & NOTIFY_ALERT != 0 {
            let _ = wr32(&eq.owner, eq.base, 12, bits & !NOTIFY_ALERT);
            return 2;
        }
        // the EVENT bit is advisory; the seqs decide
        let prod = eq.prod.lock().seq;
        let cons = rd64(&eq.owner, eq.base, 24).unwrap_or(0);
        let mut pending = prod > cons;
        if !pending && prod == cons {
            let idx = cons % eq.nchunks as u64;
            let off = EQ_HDR + idx * eq.chunk_size as u64;
            let prog = rd32(&eq.owner, eq.base, off + 4).unwrap_or(0) & !EQ_FULL;
            let cons_off = rd64(&eq.owner, eq.base, 40).unwrap_or(0);
            pending = cons_off < prog as u64;
        }
        if pending || bits & (NOTIFY_EVENT | NOTIFY_ERROR) != 0 {
            return 1i64;
        }
        if try_find(qid).is_none() {
            return -1;
        }
        {
            let t = cur.inner();
            t.user_rsp_saved = crate::syscall::saved_user_rsp();
            t.state = TaskState::Blocked;
        }
        // parked under irq-off: check and push are one atomic section
        eq.drivers.lock().push(cur.clone());
        if crate::sched::switch_away_parked() {
            cur.inner().wake_ret as i64
        } else {
            cur.inner().state = TaskState::Running;
            eq.drivers.lock().retain(|t| !Arc::ptr_eq(t, &cur));
            -1
        }
    })
}
pub fn alert(handle: u64) -> i64 {
    let cur = match crate::sched::current() {
        Some(c) => c,
        None => return -1,
    };
    let qid = match resolve(handle, cur.proc.id, caps::QSIGNAL, "alert") {
        Some(q) => q,
        None => return -1,
    };
    let eq = match find(qid) {
        Some(e) => e,
        None => return -1,
    };
    interrupts::without_interrupts(|| {
        let n = rd32(&eq.owner, eq.base, 12).unwrap_or(0);
        let _ = wr32(&eq.owner, eq.base, 12, n | NOTIFY_ALERT);
        for t in core::mem::take(&mut *eq.drivers.lock()) {
            crate::sched::wake_parked(&t, 2);
        }
        0
    })
}
pub fn kick(handle: u64) -> i64 {
    let cur = match crate::sched::current() {
        Some(c) => c,
        None => return -1,
    };
    let qid = match resolve(handle, cur.proc.id, caps::QKICK, "kick") {
        Some(q) => q,
        None => return -1,
    };
    let eq = match find(qid) {
        Some(e) => e,
        None => return -1,
    };
    interrupts::without_interrupts(|| {
        wake_producers(&eq);
        0
    })
}
pub fn listen(handle: u64, which: u64) -> i64 {
    let cur = match crate::sched::current() {
        Some(c) => c,
        None => return -1,
    };
    let qid = match resolve(handle, cur.proc.id, caps::QLISTEN, "listen") {
        Some(q) => q,
        None => return -1,
    };
    let eq = match find(qid) {
        Some(e) => e,
        None => return -1,
    };
    match which {
        0 => *SINK_QID.lock() = qid,
        1 => {
            *TSINK_QID.lock() = qid;
            TIMER_DEADLINE.store(0, Ordering::Release);
        }
        _ => return -1,
    }
    serial_println!(
        "[eq] kernel event sink {} -> queue {} owned by pid {} (listener {})",
        if which == 0 { "kbd" } else { "timer" },
        qid,
        eq.owner.id,
        cur.proc.id
    );
    let payload = b"boot";
    post_nb(qid, OP_BOOT, payload);
    0
}
pub fn arm(deadline: u64) -> i64 {
    let cur = match crate::sched::current() {
        Some(c) => c,
        None => return -1,
    };
    let qid = *TSINK_QID.lock();
    let Some(eq) = find(qid) else {
        return -1;
    };
    if eq.owner.id != cur.proc.id {
        return -1;
    }
    TIMER_DEADLINE.store(deadline, Ordering::Release);
    0
}
pub fn timer_tick(t: u64) {
    let d = TIMER_DEADLINE.load(Ordering::Acquire);
    if d == 0 || t < d {
        return;
    }
    TIMER_DEADLINE.store(0, Ordering::Release);
    let Some(qid) = TSINK_QID.try_lock().map(|g| *g) else {
        TIMER_DEADLINE.store(d, Ordering::Release);
        return;
    };
    if qid == 0 {
        return;
    }
    if !post_nb(qid, OP_TICK, &t.to_le_bytes()) {
        TIMER_DEADLINE.store(d, Ordering::Release);
    }
}
const ZWIN_BASE: u64 = 0x4000_0000;
const ZSLOT_STRIDE: u64 = 4 * 1024 * 1024;
const ZSLOTS: u64 = 16;
const ZMAX_PAGES: usize = 64;
struct ZGift {
    gid: u64,
    owner: Arc<Process>,
    from_pid: u64,
    frames: Vec<PhysFrame<Size4KiB>>,
    bytes: u64,
    mapped_va: u64,
}
static GIFTS: Mutex<Vec<ZGift>> = Mutex::new(Vec::new());
static NEXT_GIFT: AtomicU64 = AtomicU64::new(1);
pub fn zpost(handle: u64, uaddr: u64, len: u64) -> i64 {
    if len == 0
        || len > (ZMAX_PAGES as u64) * 0x1000
        || uaddr & 0xFFF != 0
        || len & 0xFFF != 0
        || uaddr.checked_add(len).is_none_or(|end| end > USER_LIMIT)
    {
        return -1;
    }
    let cur = match crate::sched::current() {
        Some(c) => c,
        None => return -1,
    };
    let qid = match resolve(handle, cur.proc.id, caps::QPOST, "zpost") {
        Some(q) => q,
        None => return -1,
    };
    let eq = match find(qid) {
        Some(e) => e,
        None => return -1,
    };
    let npages = (len / 0x1000) as usize;
    let mut frames: Vec<PhysFrame<Size4KiB>> = Vec::new();
    {
        let mut aspace = cur.proc.aspace.lock();
        for i in 0..npages {
            let va = VirtAddr::new(uaddr + i as u64 * 0x1000);
            let Some((frame, flags)) = aspace.walk_leaf(va) else {
                serial_println!("[eq] zpost: unmapped page {} of pid {}", i, cur.proc.id);
                return -1;
            };
            // BIT_9 = kernel-owned: never givable
            if !flags.contains(PageTableFlags::USER_ACCESSIBLE)
                || !flags.contains(PageTableFlags::WRITABLE)
                || flags.contains(PageTableFlags::BIT_9)
            {
                serial_println!(
                    "[eq] zpost: page {} not givable (flags {:#x})",
                    i,
                    flags.bits()
                );
                return -1;
            }
            frames.push(frame);
        }
        for i in 0..npages {
            let page =
                Page::<Size4KiB>::containing_address(VirtAddr::new(uaddr + i as u64 * 0x1000));
            aspace.unmap_user_page(page);
        }
    }
    let gid = NEXT_GIFT.fetch_add(1, Ordering::AcqRel);
    let token = caps::install_root(caps::Obj::gift(gid), eq.owner.id);
    GIFTS.lock().push(ZGift {
        gid,
        owner: eq.owner.clone(),
        from_pid: cur.proc.id,
        frames,
        bytes: len,
        mapped_va: 0,
    });
    let mut payload = [0u8; 16];
    payload[0..8].copy_from_slice(&token.to_le_bytes());
    payload[8..16].copy_from_slice(&len.to_le_bytes());
    if post_bytes(qid, OP_ZMSG, &payload) != 0 {
        zdrop_handle(gid);
        return -1;
    }
    serial_println!(
        "[eq] zcopy: pid {} gave handle {} ({} pages) to queue {}",
        cur.proc.id,
        gid,
        npages,
        qid
    );
    token as i64
}
pub fn zmap(handle: u64) -> i64 {
    let cur = match crate::sched::current() {
        Some(c) => c,
        None => return -1,
    };
    let Some(obj) = caps::lookup(handle, cur.proc.id, caps::K_GIFT, caps::ZMAP) else {
        return -1;
    };
    let mut gifts = GIFTS.lock();
    let mapped = gifts.iter().find(|g| g.gid == obj.id).map(|g| g.mapped_va);
    let Some(mapped) = mapped else {
        return -1;
    };
    if mapped != 0 {
        return mapped as i64;
    }
    let used: Vec<u64> = gifts
        .iter()
        .filter(|x| x.mapped_va != 0)
        .map(|x| x.mapped_va)
        .collect();
    let mut va = 0u64;
    for s in 0..ZSLOTS {
        let cand = ZWIN_BASE + s * ZSLOT_STRIDE;
        if !used.contains(&cand) {
            va = cand;
            break;
        }
    }
    if va == 0 {
        serial_println!("[eq] zmap: no free slot for gid {}", obj.id);
        return -1;
    }
    let Some(g) = gifts.iter_mut().find(|g| g.gid == obj.id) else {
        return -1;
    };
    let flags = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | PageTableFlags::USER_ACCESSIBLE
        | PageTableFlags::NO_EXECUTE
        | PageTableFlags::BIT_9;
    let mut installed = 0usize;
    for (i, f) in g.frames.iter().enumerate() {
        let page = Page::<Size4KiB>::containing_address(VirtAddr::new(va + i as u64 * 0x1000));
        serial_println!(
            "[eq] zmap: page {} va {:#x} <- phys {:#x}",
            i,
            page.start_address().as_u64(),
            f.start_address().as_u64()
        );
        if g.owner
            .aspace
            .lock()
            .map_user_page(page, *f, flags)
            .is_err()
        {
            break;
        }
        installed += 1;
    }
    if installed < g.frames.len() {
        let owner = g.owner.clone();
        for i in 0..installed {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(va + i as u64 * 0x1000));
            owner.aspace.lock().unmap_user_page(page);
        }
        return -1;
    }
    g.mapped_va = va;
    serial_println!(
        "[eq] zcopy: handle {} -> {:#x} for pid {} ({} bytes)",
        obj.id,
        va,
        cur.proc.id,
        g.bytes
    );
    va as i64
}
pub fn zdone(handle: u64) -> i64 {
    let cur = match crate::sched::current() {
        Some(c) => c,
        None => return -1,
    };
    let obj = match caps::lookup(handle, cur.proc.id, caps::K_GIFT, caps::ZDONE) {
        Some(o) => o,
        None => return -1,
    };
    let mut gifts = GIFTS.lock();
    let Some(pos) = gifts.iter().position(|g| g.gid == obj.id) else {
        return -1;
    };
    let g = gifts.remove(pos);
    drop(gifts);
    caps::drop_obj(caps::Obj::gift(g.gid));
    zfree_gift(&g, "consumed");
    0
}
fn zfree_gift(g: &ZGift, why: &str) {
    if g.mapped_va != 0 {
        let mut aspace = g.owner.aspace.lock();
        for i in 0..g.frames.len() {
            let page = Page::<Size4KiB>::containing_address(VirtAddr::new(
                g.mapped_va + i as u64 * 0x1000,
            ));
            aspace.unmap_user_page(page);
        }
    }
    let n = g.frames.len();
    for f in g.frames.iter() {
        memory::set_dtag(memory::T_EQ);
        memory::dealloc_frame(*f);
    }
    serial_println!("[eq] zcopy: gift {} {} ({} pages freed)", g.gid, why, n);
}
fn zdrop_handle(gid: u64) {
    let mut gifts = GIFTS.lock();
    if let Some(pos) = gifts.iter().position(|g| g.gid == gid) {
        let g = gifts.remove(pos);
        drop(gifts);
        caps::drop_obj(caps::Obj::gift(g.gid));
        zfree_gift(&g, "aborted");
    }
}
fn zdrop_process(pid: u64) {
    let dead: Vec<ZGift> = {
        let mut gifts = GIFTS.lock();
        let (dead, rest): (Vec<_>, Vec<_>) = gifts
            .drain(..)
            .partition(|g| g.owner.id == pid);
        *gifts = rest;
        dead
    };
    for g in dead {
        caps::drop_obj(caps::Obj::gift(g.gid));
        zfree_gift(&g, "dropped");
    }
}
pub fn kbd_event(scancode: u8, ascii: u8) {
    let Some(qid) = SINK_QID.try_lock().map(|g| *g) else {
        return;
    };
    if qid == 0 {
        return;
    }
    post_nb(qid, OP_KERNEL_EVENT, &[scancode, ascii]);
}
pub fn close_process(pid: u64) {
    let dead: Vec<(u64, Arc<Eq>)> = {
        let mut reg = EQS.lock();
        let (mine, rest): (Vec<_>, Vec<_>) = reg.drain(..).partition(|(_, e)| e.owner.id == pid);
        *reg = rest;
        mine
    };
    for (qid, eq) in dead {
        caps::drop_obj(caps::Obj::eq(qid));
        if qid == *SINK_QID.lock() {
            *SINK_QID.lock() = 0;
        }
        if qid == *TSINK_QID.lock() {
            *TSINK_QID.lock() = 0;
            TIMER_DEADLINE.store(0, Ordering::Release);
        }
        raise_error(&eq, E_CLOSED);
        interrupts::without_interrupts(|| {
            for t in core::mem::take(&mut *eq.drivers.lock()) {
                crate::sched::wake_parked(&t, (-1i64) as u64);
            }
            for t in core::mem::take(&mut *eq.producers.lock()) {
                crate::sched::wake_parked(&t, (-1i64) as u64);
            }
        });
        serial_println!("[eq] queue {} closed (owner {} gone)", qid, pid);
    }
    zdrop_process(pid);
}
pub fn detach_process(pid: u64) -> Vec<Arc<Task>> {
    let mut out = Vec::new();
    for (_, eq) in EQS.lock().iter() {
        let mut drivers = eq.drivers.lock();
        let (mine, rest): (Vec<_>, Vec<_>) = drivers.drain(..).partition(|t| t.proc.id == pid);
        drivers.extend(rest);
        out.extend(mine);
        let mut producers = eq.producers.lock();
        let (mine, rest): (Vec<_>, Vec<_>) = producers.drain(..).partition(|t| t.proc.id == pid);
        producers.extend(rest);
        out.extend(mine);
    }
    out
}
