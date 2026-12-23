#include <shizoley/eq.hpp>
#include <shizoley/io.hpp>
#include <shizoley/syscall.hpp>
using namespace shz;
static unsigned char stack1[8192] __attribute__((aligned(16)));
static unsigned char stack2[8192] __attribute__((aligned(16)));
static unsigned char eqmem[48 + 4 * 512] __attribute__((aligned(8)));
extern "C" void worker(u64 arg) {
    for (u64 i = 0; i < 3; ++i) {
        println("[t", arg, "] tick ", i);
    }
    exit(0);
}
namespace {
bool g_first_event = true;
bool g_zcopy_ok = false;
void on_event(const EqEvent& ev) {
    if (ev.opcode == EQ_OP_ZMSG && ev.len >= 16) {
        u64 handle = 0;
        u64 bytes = 0;
        for (int i = 7; i >= 0; --i) {
            handle = (handle << 8) | ev.payload[i];
        }
        for (int i = 15; i >= 8; --i) {
            bytes = (bytes << 8) | ev.payload[i];
        }
        long va = eq_zmap(static_cast<long>(handle));
        if (va < 0) {
            println("[eq] zcopy: zmap failed for handle ", handle);
            return;
        }
        const u8* p = reinterpret_cast<const u8*>(static_cast<u64>(va));
        bool ok = true;
        for (u64 i = 0; i < bytes; ++i) {
            if (p[i] != static_cast<u8>(i & 0xFF)) {
                ok = false;
                break;
            }
        }
        eq_zdone(static_cast<long>(handle));
        if (ok) {
            println("[eq] zcopy: ", bytes, " bytes via handle ", handle,
                    ": pattern ok");
            g_zcopy_ok = true;
        } else {
            println("[eq] zcopy: pattern MISMATCH via handle ", handle);
        }
        return;
    }
    if (g_first_event) {
        char name[8];
        u64 k = 0;
        for (u32 i = 0; i < ev.len && k < 7; ++i) {
            name[k++] = static_cast<char>(ev.payload[i]);
        }
        name[k] = '\0';
        println("[eq] first event: '", name, "' op ",
                static_cast<u64>(ev.opcode), " from ", ev.sender);
        g_first_event = false;
    }
}
long request(long pid, const char* what, u64 len, char* buf, u64 max) {
    for (u64 i = 0; i < max; ++i) {
        buf[i] = 0;
    }
    send(static_cast<u64>(pid), what, len);
    return recv(static_cast<u64>(pid), buf, max);
}
}
namespace shz {
int main() {
    println("[init] pid ", static_cast<u64>(getpid()));
    long t1 = thread_create(worker, stack1 + sizeof(stack1), 1);
    long t2 = thread_create(worker, stack2 + sizeof(stack2), 2);
    println("[init] threads: ", static_cast<u64>(t1), " ", static_cast<u64>(t2));
    long hello = spawn("hello", 5);
    println("[init] spawned hello (", static_cast<u64>(hello), ")");
    send(static_cast<u64>(hello), "ping", 5);
    char buf[128];
    long from = recv(static_cast<u64>(hello), buf, sizeof(buf));
    println("[init] ", buf, " from ", static_cast<u64>(from));
    long caps = spawn("capsdemo", 8);
    println("[init] spawned capsdemo (", static_cast<u64>(caps), ")");
    long fux = spawn("fuxdemo", 7);
    println("[init] spawned fuxdemo (", static_cast<u64>(fux), ")");
    long uar = spawn("uardemo", 7);
    println("[init] spawned uardemo (", static_cast<u64>(uar), ")");
    long shm = spawn("shmdemo", 7);
    println("[init] spawned shmdemo (", static_cast<u64>(shm), ")");
    long fsd = spawn("fsd", 3);
    long rtcd = spawn("rtcd", 4);
    println("[init] spawned fsd (", static_cast<u64>(fsd), ") rtcd (",
            static_cast<u64>(rtcd), ")");
    long console = spawn("consoled", 8);
    println("[init] spawned consoled (", static_cast<u64>(console), ")");
    long gd = spawn("gdemo", 5);
    println("[init] spawned gdemo (", static_cast<u64>(gd), ")");
    long gd64 = spawn("gdemo64", 7);
    println("[init] spawned gdemo64 (", static_cast<u64>(gd64), ")");
    long dd = spawn("devd", 4);
    println("[init] spawned devd (", static_cast<u64>(dd), ")");
    long simd = spawn("simd", 4);
    long mall = spawn("mall", 4);
    long netd = spawn("netd", 4);
    println("[init] spawned simd (", static_cast<u64>(simd), ") mall (",
            static_cast<u64>(mall), ") netd (", static_cast<u64>(netd), ")");
    request(fsd, "motd", 4, buf, sizeof(buf));
    buf[127] = '\0';
    println("[init] fsd says: ", buf);
    u8 wmsg[17];
    wmsg[0] = 'W';
    wmsg[1] = ':';
    wmsg[2] = 'l';
    wmsg[3] = 'o';
    wmsg[4] = 'g';
    wmsg[5] = 0;
    wmsg[6] = '9';
    wmsg[7] = 0;
    const char* payload = "hello fsd";
    for (int i = 0; i < 9; ++i) {
        wmsg[8 + i] = static_cast<u8>(payload[i]);
    }
    send(static_cast<u64>(fsd), wmsg, sizeof(wmsg));
    char wrep[4];
    long wfrom = recv(static_cast<u64>(fsd), wrep, sizeof(wrep));
    bool wok = wfrom == fsd && wrep[0] == 'O' && wrep[1] == 'K' && wrep[2] == 'W';
    request(fsd, "log", 3, buf, sizeof(buf));
    buf[127] = '\0';
    const char* want = "hello fsd";
    bool back = buf[9] == '\0';
    for (int i = 0; i < 9 && back; ++i) {
        back = buf[i] == want[i];
    }
    if (wok && back) {
        println("[init] fsd write ok (9 bytes round trip)");
    } else {
        println("[init] fsd write failed (", static_cast<u64>(wfrom), ")");
    }
    request(rtcd, "time", 4, buf, sizeof(buf));
    buf[127] = '\0';
    println("[init] rtc says: ", buf);
    long netdemo = spawn("netdemo", 7);
    println("[init] spawned netdemo (", static_cast<u64>(netdemo), ")");
    long timed = spawn("timed", 5);
    long killp = spawn("kill", 4);
    println("[init] spawned timed (", static_cast<u64>(timed), ") kill (",
            static_cast<u64>(killp), ")");
    long sleeper = spawn("sleeper", 7);
    long ps1 = spawn("ps", 2);
    println("[init] spawned sleeper (", static_cast<u64>(sleeper), ") ps (",
            static_cast<u64>(ps1), ")");
    u64 t0 = ticks();
    if (tsleep(400) == 0) {
        println("[init] napped (measured ", (ticks() - t0) * 10, "ms)");
    } else {
        println("[init] timer daemon unavailable");
    }
    u8 kt[8];
    u64 target = static_cast<u64>(sleeper);
    for (int i = 0; i < 8; ++i) {
        kt[i] = static_cast<u8>((target >> (8 * i)) & 0xFF);
    }
    send(static_cast<u64>(killp), kt, sizeof(kt));
    u8 krep[4];
    long kfrom = recv(static_cast<u64>(killp), krep, sizeof(krep));
    if (kfrom == killp && krep[0] == 'K' && krep[1] == 'O') {
        println("[init] kill ok");
    } else {
        println("[init] kill failed");
    }
    spawn("ps", 2);
    eqmem[4] = 0x00;
    eqmem[5] = 0x02;
    eqmem[8] = 4;
    long q = eq_setup(eqmem, sizeof(eqmem));
    println("[init] event queue root handle ", static_cast<u64>(q));
    long hhello = eq_grant(q, static_cast<u64>(hello), EQ_RIGHT_POST);
    if (hhello < 0) {
        println("[init] grant to hello failed");
        return 1;
    }
    eq_alert(q);
    if (eq_wait(q) == 2) {
        println("[eq] wait: alerted (wait canceled)");
    }
    char msg[11];
    msg[0] = 'E';
    msg[1] = 'Q';
    msg[2] = 'H';
    u64 tok = static_cast<u64>(hhello);
    for (int i = 0; i < 8; ++i) {
        msg[3 + i] = static_cast<char>(tok >> (8 * i));
    }
    send(static_cast<u64>(hello), msg, sizeof(msg));
    u32 total = 0;
    u32 milestone = 0;
    while (total < 101) {
        total += eq_drive(q, eqmem, on_event);
        while (total >= milestone + 25 && milestone < 100) {
            milestone += 25;
            println("[eq] ", static_cast<u64>(milestone), " events in");
        }
        if (total < 101 && eq_wait(q) < 0) {
            break;
        }
    }
    println("[init] drained ", static_cast<u64>(total), " events, bye");
    for (int i = 0; i < 200 && !g_zcopy_ok; ++i) {
        total += eq_drive(q, eqmem, on_event);
        if (eq_wait(q) < 0) {
            break;
        }
    }
    if (!g_zcopy_ok) {
        println("[eq] zcopy: gift never arrived");
    }
    return 0;
}
}
