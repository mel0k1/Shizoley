#include <shizoley/heap.hpp>
#include <shizoley/syscall.hpp>
namespace shz {
namespace {
struct Block {
    u64 size;
    u64 used;
    Block* next;
};
constexpr u64 HDR = 32;
constexpr u64 SPLIT_MIN = 64;
constexpr u64 GROW_PAGES = 8;
u8* g_base = nullptr;
u8* g_end = nullptr;
Block* g_head = nullptr;
bool grow_to(u64 total) {
    if (g_base == nullptr) {
        long old = syscall(Sys::heap_grow, GROW_PAGES);
        if (old < 0) {
            return false;
        }
        u64 base = static_cast<u64>(old);
        g_base = reinterpret_cast<u8*>(base);
        g_end = reinterpret_cast<u8*>(base + GROW_PAGES * 4096);
    }
    while (g_base != nullptr && static_cast<u64>(g_end - g_base) < total) {
        long old = syscall(Sys::heap_grow, GROW_PAGES);
        if (old < 0) {
            return false;
        }
        u64 base = reinterpret_cast<u64>(g_base);
        g_end = reinterpret_cast<u8*>(base + static_cast<u64>(g_end - g_base) + GROW_PAGES * 4096);
    }
    return true;
}
u64 aligned(u64 n) {
    return (n + 15) & ~static_cast<u64>(15);
}
}
void* malloc(u64 n) {
    if (n == 0) {
        n = 1;
    }
    u64 need = aligned(n);
    if (!grow_to(need + HDR)) {
        return nullptr;
    }
    if (g_head == nullptr) {
        g_head = reinterpret_cast<Block*>(g_base);
        g_head->size = static_cast<u64>(g_end - g_base) - HDR;
        g_head->used = 0;
        g_head->next = nullptr;
    }
    Block* prev = nullptr;
    Block* b = g_head;
    while (b != nullptr && (b->used != 0 || b->size < need)) {
        prev = b;
        b = b->next;
    }
    if (b == nullptr) {
        u64 mapped = static_cast<u64>(g_end - g_base);
        if (!grow_to(mapped + HDR + need + SPLIT_MIN)) {
            return nullptr;
        }
        b = reinterpret_cast<Block*>(g_base + mapped);
        b->size = static_cast<u64>(g_end - g_base) - mapped - HDR;
        b->used = 0;
        b->next = nullptr;
        if (prev != nullptr) {
            prev->next = b;
        } else {
            g_head = b;
        }
    }
    if (b->size >= need + HDR + SPLIT_MIN) {
        Block* rest = reinterpret_cast<Block*>(reinterpret_cast<u8*>(b) + HDR + need);
        rest->size = b->size - need - HDR;
        rest->used = 0;
        rest->next = b->next;
        b->next = rest;
        b->size = need;
    }
    b->used = b->size;
    return reinterpret_cast<u8*>(b) + HDR;
}
void free(void* p) {
    if (p == nullptr) {
        return;
    }
    Block* b = reinterpret_cast<Block*>(static_cast<u8*>(p) - HDR);
    b->used = 0;
    Block* n = b->next;
    while (n != nullptr && n->used == 0) {
        b->size += n->size + HDR;
        b->next = n->next;
        n = b->next;
    }
    Block* prev = nullptr;
    Block* c = g_head;
    while (c != nullptr && c != b) {
        prev = c;
        c = c->next;
    }
    if (prev != nullptr && prev->used == 0) {
        prev->size += b->size + HDR;
        prev->next = b->next;
    }
}
void* calloc(u64 n, u64 sz) {
    u64 total = n * sz;
    void* p = malloc(total);
    if (p != nullptr) {
        u8* d = static_cast<u8*>(p);
        for (u64 i = 0; i < total; ++i) {
            d[i] = 0;
        }
    }
    return p;
}
void* realloc(void* p, u64 n) {
    if (p == nullptr) {
        return malloc(n);
    }
    if (n == 0) {
        free(p);
        return nullptr;
    }
    Block* b = reinterpret_cast<Block*>(static_cast<u8*>(p) - HDR);
    u64 old = b->used;
    if (aligned(n) <= aligned(old)) {
        return p;
    }
    void* q = malloc(n);
    if (q == nullptr) {
        return nullptr;
    }
    u8* s = static_cast<u8*>(p);
    u8* d = static_cast<u8*>(q);
    u64 keep = old < n ? old : n;
    for (u64 i = 0; i < keep; ++i) {
        d[i] = s[i];
    }
    free(p);
    return q;
}
}
