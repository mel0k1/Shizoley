#include <shizoley/io.hpp>
#include <shizoley/syscall.hpp>
#include <shizoley/types.hpp>
using namespace shz;
namespace {
const unsigned char guest_code[] = {
    0x31, 0xFF,
    0xB8, 0x00, 0xB8,
    0x8E, 0xC0,
    0xBE, 0x40, 0x00,
    0xAC,
    0x08, 0xC0,
    0x74, 0x05,
    0xB4, 0x0F,
    0xAB,
    0xEB, 0xF6,
    0xB8, 0xEF, 0xBE,
    0x0F, 0x01, 0xC1,
    0x3D, 0xEB, 0x1C,
    0x75, 0x08,
    0xB8, 0x00, 0x10,
    0x8E, 0xE0,
    0xBE, 0x00, 0xF0,
    0x31, 0xFF,
    0xAC,
    0x08, 0xC0,
    0x74, 0x05,
    0xB4, 0x2A,
    0xAB,
    0xEB, 0xFB,
    0x0F, 0x01, 0xC1,
    0xEB, 0xFE,
    0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
    'V', 'E', 'D', 'A', ' ', 'V', 'M', 'X', ' ', 'O', 'K', 0,
};
static_assert(sizeof(guest_code) == 0x4C, "blob layout");
const unsigned char int20_handler[] = {
    0x26, 0xC6, 0x06, 0x00, 0x81, 0x49,
    0x26, 0xFE, 0x06, 0x02, 0x81,
    0xCF,
};
const char mapped_str[] = "GPRS+MAP OK";
}
namespace shz {
int main() {
    long g = guest_create(256);
    if (g < 0) {
        println("[gdemo] vmx unavailable (guest_create refused)");
        return 0;
    }
    println("[gdemo] guest ", static_cast<u64>(g), " created (vmcs+ept+1MiB)");
    volatile u8* win = reinterpret_cast<volatile u8*>(GUEST_WINDOW);
    for (u64 i = 0; i < sizeof(guest_code); ++i) {
        win[i] = guest_code[i];
    }
    long total = guest_map(g, 1);
    if (total != 257) {
        println("[gdemo] guest_map failed (", static_cast<u64>(total), ")");
        guest_destroy(g);
        return 1;
    }
    println("[gdemo] guest_map: guest ram now ", static_cast<u64>(total), " pages");
    volatile u8* mapped = win + 0x100000;
    for (u64 i = 0; i < sizeof(mapped_str); ++i) {
        mapped[i] = static_cast<u8>(mapped_str[i]);
    }
    win[0x80] = 0x00;
    win[0x81] = 0x02;
    win[0x82] = 0x00;
    win[0x83] = 0x00;
    for (u64 i = 0; i < sizeof(int20_handler); ++i) {
        win[0x200 + i] = int20_handler[i];
    }
    VcpuExit ve{};
    long reason = -1;
    int stage = 0;
    bool pi_active = false;
    for (int i = 0; i < 1000; ++i) {
        reason = vcpu_run(g, &ve);
        if (reason < 0) {
            println("[gdemo] vcpu_run failed");
            guest_destroy(g);
            return 1;
        }
        if (reason == static_cast<long>(VmxExit::ext_int) ||
            reason == static_cast<long>(VmxExit::preempt_timer)) {
            continue;
        }
        if (reason == static_cast<long>(VmxExit::vmcall) && stage == 0) {
            stage = 1;
            ve.gprs[0] = 0x1CEB;
            ve.flags = EXIT_IN_GPRS;
            continue;
        }
        if (reason == static_cast<long>(VmxExit::vmcall) && stage == 1) {
            stage = 2;
            ve.flags = EXIT_INJECT;
            ve.inject = vexit_extint(0x20);
            ve.err = 0;
            ve.instr_len = 0;
            continue;
        }
        if (reason == static_cast<long>(VmxExit::vmcall) && stage == 2) {
            stage = 3;
            ve.flags = 0;
            if (guest_pi(g, 0x20) == 0) {
                pi_active = true;
                continue;
            }
            println("[gdemo] posted interrupts unavailable (no apicv/vid)");
            break;
        }
        break;
    }
    println("[gdemo] exit reason ", static_cast<u64>(reason), " rip ", ve.out[1]);
    if (pi_active) {
        for (int i = 0; i < 400; ++i) {
            reason = vcpu_run(g, &ve);
            if (reason < 0) {
                break;
            }
        }
        u64 posted = win[0xB8102];
        println("[gdemo] posted: ", posted,
                " int 0x20 deliveries via vid (1 was the manual inject)");
        guest_pi(g, 0);
    }
    char text[16];
    u64 n = 0;
    for (u64 i = 0; i < 15; ++i) {
        u8 c = win[0xB8000 + i * 2];
        if (c == 0) {
            break;
        }
        text[n++] = static_cast<char>(c);
    }
    text[n] = '\0';
    println("[gdemo] guest says: '", text, "'");
    if (win[0xB8100] == 'I') {
        println("[gdemo] inject: int 0x20 handler ran (two-way exit ok)");
    } else {
        println("[gdemo] inject: handler did not run");
    }
    if (guest_destroy(g) == 0) {
        println("[gdemo] guest destroyed, frames back in the pool");
    }
    return 0;
}
}
