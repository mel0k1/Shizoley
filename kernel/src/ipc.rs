use crate::sched;
use crate::task::{Process, Task, TaskState};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::Ordering;
use spin::Mutex;
use x86_64::instructions::interrupts;
pub const MAX_MSG: usize = 4096;
pub const MAILBOX_CAP: usize = 32;
pub struct Message {
    pub from: u64,
    pub data: Vec<u8>,
}
static PROCESSES: Mutex<Vec<Weak<Process>>> = Mutex::new(Vec::new());
pub fn register(proc: &Arc<Process>) {
    let mut list = PROCESSES.lock();
    list.retain(|w| w.upgrade().is_some());
    list.push(Arc::downgrade(proc));
}
pub fn unregister(pid: u64) {
    let mut list = PROCESSES.lock();
    list.retain(|w| match w.upgrade() {
        Some(p) => p.id != pid,
        None => false,
    });
}
pub fn find(pid: u64) -> Option<Arc<Process>> {
    let mut list = PROCESSES.lock();
    list.retain(|w| w.upgrade().is_some());
    list.iter().find_map(|w| {
        let p = w.upgrade()?;
        (p.id == pid).then_some(p)
    })
}
pub fn snapshot() -> Vec<Arc<Process>> {
    let mut list = PROCESSES.lock();
    list.retain(|w| w.upgrade().is_some());
    let mut out: Vec<Arc<Process>> = list.iter().filter_map(|w| w.upgrade()).collect();
    drop(list);
    out.sort_by_key(|p| p.id);
    out
}
pub fn ps(buf: u64, max: u64) -> i64 {
    let list = snapshot();
    let n = list.len().min(max as usize).min(128);
    let mut blob: Vec<u8> = Vec::with_capacity(n * 40);
    for p in list.iter().take(n) {
        let mut name = [0u8; 16];
        for (i, b) in p.name.bytes().take(16).enumerate() {
            name[i] = b;
        }
        let alive = p.alive.load(Ordering::Acquire) as u64;
        blob.extend_from_slice(&p.id.to_le_bytes());
        blob.extend_from_slice(&alive.to_le_bytes());
        blob.extend_from_slice(&u64::from(alive == 0).to_le_bytes());
        blob.extend_from_slice(&name);
    }
    if crate::uar::copy_to_user(buf, &blob) != 0 {
        return -1;
    }
    n as i64
}
static SEND_DBG: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub fn send(sender: &Arc<Task>, dest_pid: u64, buf: u64, len: u64) -> i64 {
    let dn = SEND_DBG.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    if dn < 64 {
        crate::serial_println!(
            "[ipc] dbg send #{} from {} -> {}",
            dn,
            sender.proc.id,
            dest_pid
        );
    }
    if len == 0 || len as usize > MAX_MSG {
        return -1;
    }
    if dest_pid == 0 {
        return -1;
    }
    let mut data = alloc::vec![0u8; len as usize];
    if crate::uar::copy_from_user(buf, &mut data) != 0 {
        return -1;
    }
    let from = sender.proc.id;
    let Some(dest) = find(dest_pid) else {
        return -1;
    };
    interrupts::without_interrupts(|| {
        let waiter = {
            let mut waiters = dest.waiters.lock();
            let pos = waiters.iter().position(|t| {
                matches!(
                    t.inner().blocked,
                    Some(b) if b.src == 0 || b.src == from
                )
            });
            pos.map(|i| waiters.remove(i))
        };
        if let Some(waiter) = waiter {
            let (wbuf, wmax) = {
                let t = waiter.inner();
                let b = t.blocked.expect("parked waiter without recv record");
                (b.buf, b.max as usize)
            };
            // handoff writes the parked waiter's buffer
            let mut asm = waiter.proc.aspace.lock();
            let wb = asm.write_bytes(wbuf, &data);
            drop(asm);
            if data.len() <= wmax && wb {
                let t = waiter.inner();
                t.wake_ret = from;
                t.state = TaskState::Ready;
                t.blocked = None;
                sched::push_ready(waiter.clone());
                return 0;
            }
            dest.waiters.lock().push(waiter);
            return -1;
        }
        let mut mb = dest.mailbox.lock();
        if mb.len() >= MAILBOX_CAP {
            return -1;
        }
        mb.push_back(Message { from, data });
        0
    })
}
pub enum Recv {
    Empty,
    Delivered(u64),
    Bad,
}
pub fn try_recv(receiver: &Arc<Task>, src: u64, buf: u64, max: u64) -> Recv {
    let proc = &receiver.proc;
    let mut mb = proc.mailbox.lock();
    let Some(idx) = mb
        .iter()
        .position(|m| (src == 0 || m.from == src) && m.data.len() <= max as usize)
    else {
        let stuck = mb.iter().any(|m| src == 0 || m.from == src);
        return if stuck { Recv::Bad } else { Recv::Empty };
    };
    let msg = mb.remove(idx).expect("position vanished");
    if crate::uar::copy_to_user(buf, &msg.data) != 0 {
        mb.push_front(msg);
        return Recv::Bad;
    }
    Recv::Delivered(msg.from)
}
