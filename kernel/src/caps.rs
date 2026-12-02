use alloc::vec::Vec;
use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;
pub const K_EQ: u32 = 1;
pub const K_GUEST: u32 = 2;
pub const K_GIFT: u32 = 3;
pub const K_MEM: u32 = 4;
pub const QPOST: u32 = 1;
pub const QWAIT: u32 = 2;
pub const QKICK: u32 = 4;
pub const QLISTEN: u32 = 8;
pub const QSIGNAL: u32 = 16;
pub const QGRANT: u32 = 32;
pub const GRUN: u32 = 1;
pub const GMAP: u32 = 2;
pub const GMODE: u32 = 4;
pub const GPI: u32 = 8;
pub const GDESTROY: u32 = 16;
pub const GGRANT: u32 = 32;
pub const GDEV: u32 = 64;
pub const ZMAP: u32 = 1;
pub const ZDONE: u32 = 2;
pub const MMAP_R: u32 = 1;
pub const MMAP_W: u32 = 2;
pub const MGRANT: u32 = 4;
fn rights_mask(kind: u32) -> u32 {
    match kind {
        K_EQ => QPOST | QWAIT | QKICK | QLISTEN | QSIGNAL | QGRANT,
        K_GUEST => GRUN | GMAP | GMODE | GPI | GDESTROY | GGRANT | GDEV,
        K_GIFT => ZMAP | ZDONE,
        K_MEM => MMAP_R | MMAP_W | MGRANT,
        _ => 0,
    }
}
const CYCLE_SEARCH_LIMIT: usize = 4096;
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Obj {
    pub kind: u32,
    pub id: u64,
}
impl Obj {
    pub fn eq(id: u64) -> Obj {
        Obj { kind: K_EQ, id }
    }
    pub fn guest(id: u64) -> Obj {
        Obj { kind: K_GUEST, id }
    }
    pub fn gift(id: u64) -> Obj {
        Obj { kind: K_GIFT, id }
    }
    pub fn mem(id: u64) -> Obj {
        Obj { kind: K_MEM, id }
    }
}
#[derive(Clone, Copy)]
struct Instance {
    token: u64,
    obj: Obj,
    pid: u64,
    bits: u32,
    parent: u64,
}
static INSTANCES: Mutex<Vec<Instance>> = Mutex::new(Vec::new());
static RNG: AtomicU64 = AtomicU64::new(0);
fn rnd() -> u64 {
    loop {
        let cur = RNG.load(Ordering::Relaxed);
        let mut x = cur;
        if x == 0 {
            let (lo, hi): (u32, u32);
            unsafe {
                asm!("rdtsc", out("eax") lo, out("edx") hi, options(nostack, nomem));
            }
            x = ((hi as u64) << 32) | lo as u64 | 1;
        }
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x &= !(1u64 << 63);
        if RNG
            .compare_exchange_weak(cur, x, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return x;
        }
    }
}
pub fn install_root(obj: Obj, owner_pid: u64) -> u64 {
    let token = rnd();
    INSTANCES.lock().push(Instance {
        token,
        obj,
        pid: owner_pid,
        bits: rights_mask(obj.kind),
        parent: 0,
    });
    token
}
pub fn lookup(token: u64, pid: u64, kind: u32, need: u32) -> Option<Obj> {
    let inst = INSTANCES.lock();
    inst.iter()
        .find(|i| i.token == token && i.pid == pid && i.obj.kind == kind)
        .filter(|i| i.bits & need == need)
        .map(|i| i.obj)
}
pub fn obj_of(token: u64, pid: u64) -> Option<Obj> {
    let inst = INSTANCES.lock();
    inst.iter()
        .find(|i| i.token == token && i.pid == pid)
        .map(|i| i.obj)
}
pub enum GrantErr {
    Bad,
    NoRight,
    Cycle,
}
pub fn grant(token: u64, caller_pid: u64, target_pid: u64, bits: u32) -> Result<u64, GrantErr> {
    if target_pid == 0 || bits == 0 {
        return Err(GrantErr::Bad);
    }
    let mut inst = INSTANCES.lock();
    let parent = match inst
        .iter()
        .find(|i| i.token == token && i.pid == caller_pid)
    {
        Some(p) => *p,
        None => return Err(GrantErr::Bad),
    };
    if bits & !rights_mask(parent.obj.kind) != 0 {
        return Err(GrantErr::Bad);
    }
    let grant_bit = match parent.obj.kind {
        K_EQ => QGRANT,
        K_GUEST => GGRANT,
        K_MEM => MGRANT,
        _ => 0,
    };
    if grant_bit == 0 || parent.bits & grant_bit == 0 || bits & !parent.bits != 0 {
        return Err(GrantErr::NoRight);
    }
    // a grant back to an ancestor would loop revoke
    let mut hop = parent;
    let mut looked = 0usize;
    loop {
        if hop.pid == target_pid {
            return Err(GrantErr::Cycle);
        }
        if hop.parent == 0 {
            break;
        }
        looked += 1;
        if looked > CYCLE_SEARCH_LIMIT {
            return Err(GrantErr::Cycle);
        }
        match inst
            .iter()
            .find(|i| i.token == hop.parent && i.obj == parent.obj)
        {
            Some(next) => hop = *next,
            None => break,
        }
    }
    let child = rnd();
    inst.push(Instance {
        token: child,
        obj: parent.obj,
        pid: target_pid,
        bits,
        parent: parent.token,
    });
    Ok(child)
}
pub fn revoke(token: u64, caller_pid: u64) -> Result<usize, GrantErr> {
    let mut inst = INSTANCES.lock();
    let target = match inst.iter().find(|i| i.token == token) {
        Some(t) => *t,
        None => return Err(GrantErr::Bad),
    };
    let mut authorized = inst
        .iter()
        .any(|i| i.obj == target.obj && i.parent == 0 && i.pid == caller_pid);
    if !authorized {
        let mut hop = target;
        loop {
            if hop.pid == caller_pid {
                authorized = true;
                break;
            }
            if hop.parent == 0 {
                break;
            }
            match inst
                .iter()
                .find(|i| i.token == hop.parent && i.obj == target.obj)
            {
                Some(next) => hop = *next,
                None => break,
            }
        }
    }
    if !authorized {
        return Err(GrantErr::Bad);
    }
    if target.parent == 0 && target.pid == caller_pid {
        return Err(GrantErr::Bad);
    }
    let mut killed: Vec<u64> = alloc::vec![token];
    let mut n = 0usize;
    loop {
        let mut grew = false;
        inst.retain(|i| {
            if i.token == token && i.pid == caller_pid {
                return true;
            }
            if i.token == token || killed.contains(&i.parent) {
                killed.push(i.token);
                n += 1;
                grew = true;
                return false;
            }
            true
        });
        if !grew {
            break;
        }
    }
    Ok(n)
}
pub fn drop_process(pid: u64) {
    INSTANCES.lock().retain(|i| i.pid != pid);
}
pub fn drop_obj(obj: Obj) {
    INSTANCES.lock().retain(|i| i.obj != obj);
}
