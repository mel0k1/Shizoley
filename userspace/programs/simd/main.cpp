#include <shizoley/io.hpp>
#include <shizoley/syscall.hpp>
#include <shizoley/types.hpp>
using namespace shz;
namespace {
struct Leaf {
    u32 a;
    u32 b;
    u32 c;
    u32 d;
};
Leaf cpuid(u32 leaf) {
    Leaf r{0, 0, 0, 0};
    asm volatile("cpuid" : "=a"(r.a), "=b"(r.b), "=c"(r.c), "=d"(r.d) : "a"(leaf), "c"(0u));
    return r;
}
u64 xgetbv() {
    u32 lo = 0;
    u32 hi = 0;
    asm volatile("xgetbv" : "=a"(lo), "=d"(hi) : "c"(0u));
    return (static_cast<u64>(hi) << 32) | lo;
}
}
namespace shz {
int main() {
    long v = syscall(Sys::abi);
    if (v != 1) {
        println("[simd] abi mismatch ", static_cast<u64>(v));
        return 1;
    }
    println("[simd] abi v1 ok");
    alignas(16) float x[4] = {1.0f, 2.0f, 3.0f, 4.0f};
    alignas(16) float y[4] = {10.0f, 20.0f, 30.0f, 40.0f};
    alignas(16) float z[4] = {0.0f, 0.0f, 0.0f, 0.0f};
    asm volatile("movaps (%1), %%xmm0\n\taddps (%2), %%xmm0\n\tmovaps %%xmm0, (%0)"
                 :
                 : "r"(z), "r"(x), "r"(y)
                 : "xmm0", "memory");
    bool sse = z[0] == 11.0f && z[1] == 22.0f && z[2] == 33.0f && z[3] == 44.0f;
    if (!sse) {
        println("[simd] sse mismatch");
        return 2;
    }
    println("[simd] sse ok");
    Leaf l1 = cpuid(1);
    bool osxsave = (l1.c & (1u << 27)) != 0;
    bool avx = (l1.c & (1u << 28)) != 0;
    if (!osxsave || !avx) {
        println("[simd] avx unavailable");
        return 0;
    }
    u64 xcr0 = xgetbv();
    if ((xcr0 & 6u) != 6u) {
        println("[simd] avx unavailable (xcr0 ", xcr0, ")");
        return 0;
    }
    alignas(32) float a[8] = {1.0f, 2.0f, 3.0f, 4.0f, 5.0f, 6.0f, 7.0f, 8.0f};
    alignas(32) float b[8] = {10.0f, 20.0f, 30.0f, 40.0f, 50.0f, 60.0f, 70.0f, 80.0f};
    alignas(32) float c[8] = {0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f};
    asm volatile("vmovaps (%1), %%ymm0\n\tvaddps (%2), %%ymm0, %%ymm0\n\tvmovaps %%ymm0, (%0)\n\tvzeroupper"
                 :
                 : "r"(c), "r"(a), "r"(b)
                 : "memory");
    bool ok = c[0] == 11.0f && c[3] == 44.0f && c[7] == 88.0f;
    if (!ok) {
        println("[simd] avx mismatch");
        return 3;
    }
    println("[simd] avx ok");
    return 0;
}
}
