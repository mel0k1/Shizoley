#include <shizoley/heap.hpp>
#include <shizoley/io.hpp>
#include <shizoley/types.hpp>
using namespace shz;
namespace {
void fill(u8* p, u64 n, u8 seed) {
    for (u64 i = 0; i < n; ++i) {
        p[i] = static_cast<u8>(seed + i);
    }
}
bool check(u8* p, u64 n, u8 seed) {
    for (u64 i = 0; i < n; ++i) {
        if (p[i] != static_cast<u8>(seed + i)) {
            return false;
        }
    }
    return true;
}
}
namespace shz {
int main() {
    u8* blocks[256];
    u64 sizes[256];
    for (int i = 0; i < 256; ++i) {
        sizes[i] = 1 + static_cast<u64>((i * 37) % 512);
        blocks[i] = static_cast<u8*>(malloc(sizes[i]));
        if (blocks[i] == nullptr) {
            println("[mall] malloc failed at ", static_cast<u64>(i));
            return 1;
        }
        fill(blocks[i], sizes[i], static_cast<u8>(i));
    }
    for (int i = 0; i < 256; i += 2) {
        if (!check(blocks[i], sizes[i], static_cast<u8>(i))) {
            println("[mall] pattern mismatch at ", static_cast<u64>(i));
            return 2;
        }
        free(blocks[i]);
    }
    for (int i = 1; i < 256; i += 2) {
        if (!check(blocks[i], sizes[i], static_cast<u8>(i))) {
            println("[mall] pattern mismatch at ", static_cast<u64>(i));
            return 3;
        }
        free(blocks[i]);
    }
    void* big = malloc(6000);
    if (big == nullptr) {
        println("[mall] big malloc failed");
        return 4;
    }
    fill(static_cast<u8*>(big), 6000, 7);
    void* grown = realloc(big, 12000);
    if (grown == nullptr) {
        println("[mall] realloc failed");
        return 5;
    }
    big = grown;
    if (!check(static_cast<u8*>(big), 6000, 7)) {
        println("[mall] realloc failed");
        return 5;
    }
    free(big);
    void* again = malloc(12000);
    if (again == nullptr) {
        println("[mall] reuse after free failed");
        return 6;
    }
    free(again);
    println("[mall] blocks ok (256 + 6000->12000)");
    return 0;
}
}
