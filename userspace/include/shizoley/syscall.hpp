#pragma once
#include <shizoley/types.hpp>
namespace shz {
enum class Sys : u64 {
    putc = 0,
    exit = 1,
    spawn = 2,
    thread_create = 3,
    ipc_send = 4,
    ipc_recv = 5,
    getpid = 6,
    gettid = 7,
    eq_setup = 8,
    eq_post = 9,
    eq_wait = 10,
    eq_kick = 11,
    initrd_size = 12,
    write = 13,
    kill = 14,
    guest_create = 15,
    vcpu_run = 16,
    guest_destroy = 17,
    eq_listen = 18,
    eq_grant = 19,
    eq_revoke = 20,
    guest_map = 21,
    eq_alert = 22,
    eq_zpost = 23,
    eq_zmap = 24,
    eq_zdone = 25,
    guest_mode = 26,
    guest_pi = 27,
    ps = 28,
    ticks = 29,
    tm_arm = 30,
    futex_wait = 31,
    futex_wake = 32,
    guest_device_attach = 33,
    guest_device_detach = 34,
    guest_mmio = 35,
    shm_create = 36,
    shm_map = 37,
    shm_unmap = 38,
    nic_vec = 39,
    abi = 40,
    heap_grow = 41,
    net_attach = 42,
    nic_rx = 43,
    nic_tx = 44,
    net_rng = 45,
    net_mac = 46,
};
struct PsEntry {
    u64 pid;
    u64 thr;
    u64 state;
    char name[16];
};
static_assert(sizeof(PsEntry) == 40, "ps record abi");
enum class VmxExit : long {
    ext_int = 1,
    ud = 10,
    vmcall = 18,
    io = 30,
    apic_access = 44,
    ept_violation = 49,
    ept_misconfig = 50,
    preempt_timer = 52,
    hlt = 12,
};
struct VcpuExit {
    u64 out[20];
    u64 flags;
    u64 inject;
    u64 err;
    u64 instr_len;
    u64 entry_rip;
    u64 entry_rsp;
    u64 entry_cr3;
    u64 pad;
    u64 gprs[16];
};
static_assert(sizeof(VcpuExit) == 352, "vcpu exit abi");
constexpr u64 EXIT_IN_GPRS = 1;
constexpr u64 EXIT_INJECT = 2;
constexpr u64 EXIT_IN_ENTRY = 4;
constexpr u64 vexit_extint(u64 vector) { return 0x80000000u | vector; }
constexpr u64 vexit_exception(u64 vector) {
    return 0x80000000u | (3u << 8) | (1u << 11) | vector;
}
constexpr u64 SHM_RIGHT_R = 1;
constexpr u64 SHM_RIGHT_W = 2;
[[noreturn]] void exit(long code);
long spawn(const char* name, u64 len);
long thread_create(void (*fn)(u64), void* stack_top, u64 arg);
long send(u64 pid, const void* buf, u64 len);
long recv(u64 src, void* buf, u64 max);
long getpid();
long gettid();
long kill(u64 pid);
long guest_create(u64 pages);
long guest_map(long handle, u64 count);
long vcpu_run(long handle, VcpuExit* ve);
long guest_destroy(long handle);
long guest_mode(long handle, u64 mode);
long guest_pi(long handle, u64 vector);
long guest_device_attach(long handle, u64 sid);
long guest_device_detach(long handle, u64 sid);
long guest_mmio(long handle, u64 sid, u64 bar);
long eq_alert(long qid);
long ps(PsEntry* buf, u64 max);
u64 ticks();
long tm_arm(u64 deadline_ticks);
long ps_find(const char* name);
long tsleep(u64 ms);
long futex_wait(u32* uaddr, u32 expected);
long futex_wake(u32* uaddr, u64 n);
long shm_create(u64 npages);
long shm_map(long handle, u64 va);
long shm_unmap(long handle);
long nic_vec();
long abi();
long net_attach(long eq_handle);
long nic_rx(void* buf, u64 max);
long nic_tx(const void* buf, u64 len);
u64 net_rng();
long net_mac(void* buf);
inline long syscall(Sys nr) {
    u64 ret = static_cast<u64>(nr);
    asm volatile("syscall" : "+a"(ret) : : "rcx", "r11", "memory");
    return static_cast<long>(ret);
}
inline long syscall(Sys nr, u64 a1) {
    u64 ret = static_cast<u64>(nr);
    asm volatile("syscall" : "+a"(ret) : "D"(a1) : "rcx", "r11", "memory");
    return static_cast<long>(ret);
}
inline long syscall(Sys nr, u64 a1, u64 a2) {
    u64 ret = static_cast<u64>(nr);
    asm volatile("syscall" : "+a"(ret) : "D"(a1), "S"(a2) : "rcx", "r11", "memory");
    return static_cast<long>(ret);
}
inline long syscall(Sys nr, u64 a1, u64 a2, u64 a3) {
    u64 ret = static_cast<u64>(nr);
    asm volatile("syscall" : "+a"(ret) : "D"(a1), "S"(a2), "d"(a3) : "rcx", "r11", "memory");
    return static_cast<long>(ret);
}
inline long syscall(Sys nr, u64 a1, u64 a2, u64 a3, u64 a4) {
    u64 ret = static_cast<u64>(nr);
    register u64 r10 __asm__("r10") = a4;
    asm volatile("syscall" : "+a"(ret) : "D"(a1), "S"(a2), "d"(a3), "r"(r10) : "rcx", "r11", "memory");
    return static_cast<long>(ret);
}
}
