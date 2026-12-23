#include <shizoley/io.hpp>
#include <shizoley/syscall.hpp>
#include <shizoley/types.hpp>
using namespace shz;
namespace {
void put64(u8* p, u64 v) {
    for (int i = 0; i < 8; ++i) {
        p[i] = static_cast<u8>(v >> (8 * i));
    }
}
u64 ld64(const u8* p) {
    u64 v = 0;
    for (int i = 7; i >= 0; --i) {
        v = (v << 8) | p[i];
    }
    return v;
}
long g_netd;
bool rpc(const u8* msg, u64 len, u8* rep, u64 max) {
    if (send(static_cast<u64>(g_netd), msg, len) != 0) {
        return false;
    }
    long from = recv(static_cast<u64>(g_netd), rep, max);
    return from == g_netd;
}
}
namespace shz {
int main() {
    println("[netdemo] pid ", static_cast<u64>(getpid()), ": socket client");
    long netd = ps_find("netd");
    if (netd < 0) {
        println("[netdemo] netd not running");
        return 1;
    }
    g_netd = netd;
    for (int i = 0; i < 50; ++i) {
        u8 nq[2];
        nq[0] = 'N';
        nq[1] = 'Q';
        u8 st[8];
        if (rpc(nq, 2, st, sizeof(st)) && st[0] == 'U') {
            break;
        }
        tsleep(20);
    }
    u8 nc[9];
    nc[0] = 'N';
    nc[1] = 'C';
    nc[2] = 0;
    nc[3] = 10;
    nc[4] = 0;
    nc[5] = 2;
    nc[6] = 100;
    nc[7] = 0;
    nc[8] = 7;
    u8 rep[32];
    bool conn_ok = false;
    for (int i = 0; i < 100; ++i) {
        if (rpc(nc, sizeof(nc), rep, sizeof(rep)) && rep[0] == 'O' && rep[2] == 'C') {
            conn_ok = true;
            break;
        }
        tsleep(20);
    }
    if (!conn_ok) {
        println("[netdemo] connect refused (lease pending)");
        return 1;
    }
    u64 handle = ld64(rep + 4);
    println("[netdemo] socket ", handle, " -> 10.0.2.100:7");
    u8 ns[29];
    ns[0] = 'N';
    ns[1] = 'S';
    put64(ns + 3, handle);
    put64(ns + 11, 10);
    const u8* payload = reinterpret_cast<const u8*>("hello netd");
    for (u64 i = 0; i < 10; ++i) {
        ns[19 + i] = payload[i];
    }
    bool send_ok = false;
    for (int i = 0; i < 100; ++i) {
        if (rpc(ns, sizeof(ns), rep, sizeof(rep)) && rep[0] == 'O' && rep[2] == 'S') {
            send_ok = true;
            break;
        }
        tsleep(20);
    }
    if (!send_ok) {
        println("[netdemo] send failed");
        return 1;
    }
    bool echoed = false;
    for (int i = 0; i < 200; ++i) {
        u8 nr[11];
        nr[0] = 'N';
        nr[1] = 'R';
        put64(nr + 3, handle);
        u8 data[4100];
        if (rpc(nr, 11, data, sizeof(data)) && data[0] == 'D' && data[1] == 'T') {
            u64 n = (static_cast<u64>(data[2]) << 8) | data[3];
            if (n >= 10) {
                bool ok = true;
                for (u64 j = 0; j < 10; ++j) {
                    if (data[4 + j] != payload[j]) {
                        ok = false;
                    }
                }
                if (ok) {
                    echoed = true;
                    break;
                }
            }
        }
        tsleep(10);
    }
    u8 nx[11];
    nx[0] = 'N';
    nx[1] = 'X';
    put64(nx + 3, handle);
    rpc(nx, 11, rep, sizeof(rep));
    if (echoed) {
        println("[netdemo] tcp echo ok: hello netd");
        return 0;
    }
    println("[netdemo] no echo (timeout)");
    return 1;
}
}
