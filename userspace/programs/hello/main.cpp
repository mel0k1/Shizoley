#include <shizoley/eq.hpp>
#include <shizoley/io.hpp>
#include <shizoley/syscall.hpp>
#include <shizoley/types.hpp>
using namespace shz;
namespace shz {
static unsigned char bigbuf[8192] __attribute__((aligned(4096)));
int main() {
    char buf[64];
    long from = recv(0, buf, sizeof(buf));
    println("[hello] pid ", static_cast<u64>(getpid()), " got '", buf,
            "' from ", static_cast<u64>(from));
    send(static_cast<u64>(from), "pong", 5);
    for (u64 i = 0; i < sizeof(buf); ++i) {
        buf[i] = 0;
    }
    recv(0, buf, sizeof(buf));
    if (buf[0] != 'E' || buf[1] != 'Q' || buf[2] != 'H') {
        println("[hello] no queue capability, bye");
        return 1;
    }
    u64 tok = 0;
    for (int i = 0; i < 8; ++i) {
        tok |= static_cast<u64>(static_cast<unsigned char>(buf[3 + i])) << (8 * i);
    }
    long q = static_cast<long>(tok);
    println("[hello] got capability handle");
    if (eq_wait(q) == -1) {
        println("[hello] wait denied (no WAIT right): per-op caps ok");
    } else {
        println("[hello] wait should have been denied!");
        return 1;
    }
    if (eq_post(q + 1, 1, "x", 1) == -1) {
        println("[hello] forged token denied: capabilities are unguessable");
    } else {
        println("[hello] forged token was accepted!");
        return 1;
    }
    for (u32 i = 0; i < 100; ++i) {
        char text[8];
        text[0] = 'e';
        u64 n = 1;
        u32 v = i;
        char tmp[8];
        int t = 0;
        if (v == 0) {
            tmp[t++] = '0';
        }
        while (v > 0) {
            tmp[t++] = static_cast<char>('0' + v % 10);
            v /= 10;
        }
        while (t > 0) {
            text[n++] = tmp[--t];
        }
        if (eq_post(q, 1, text, static_cast<u32>(n)) != 0) {
            println("[hello] post failed at ", static_cast<u64>(i));
            return 1;
        }
    }
    println("[hello] posted 100, bye");
    for (u32 i = 0; i < sizeof(bigbuf); ++i) {
        bigbuf[i] = static_cast<unsigned char>(i & 0xFF);
    }
    long h = eq_zpost(q, bigbuf, sizeof(bigbuf));
    if (h < 0) {
        println("[hello] zpost failed");
        return 1;
    }
    println("[hello] zposted ", static_cast<u64>(sizeof(bigbuf)),
            " bytes as handle ", static_cast<u64>(h));
    return 0;
}
}
