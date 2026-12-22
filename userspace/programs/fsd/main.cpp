#include <shizoley/heap.hpp>
#include <shizoley/io.hpp>
#include <shizoley/syscall.hpp>
#include <shizoley/types.hpp>
using namespace shz;
namespace {
struct Node {
    char name[64];
    u8* data;
    u64 len;
    u64 cap;
    Node* next;
};
Node* g_files = nullptr;
const u8* lookup(const char* name, u64* out_len) {
#ifdef FSD_NO_WALK
    (void)name;
    *out_len = 0;
    return nullptr;
#endif
    const volatile u8* img = reinterpret_cast<const volatile u8*>(INITRD_BASE);
    u64 size = static_cast<u64>(syscall(Sys::initrd_size));
    u64 off = 0;
    while (off + 512 <= size) {
        if (img[off] == 0) {
            break;
        }
        char namebuf[101];
        u32 nl = 0;
        while (nl < 100 && img[off + nl] != 0) {
            namebuf[nl] = static_cast<char>(img[off + nl]);
            ++nl;
        }
        namebuf[nl] = '\0';
        u64 fsize = 0;
        for (int i = 0; i < 11; ++i) {
            u8 c = img[off + 124 + i];
            if (c >= '0' && c <= '7') {
                fsize = fsize * 8 + (c - '0');
            }
        }
        u64 data = off + 512;
        if (data + fsize > size) {
            break;
        }
        u32 i = 0;
        while (name[i] != '\0' && i < nl && namebuf[i] == name[i]) {
            ++i;
        }
        if (name[i] == '\0' && i == nl) {
            *out_len = fsize;
            return const_cast<const u8*>(
                reinterpret_cast<const volatile u8*>(INITRD_BASE + data));
        }
        off = data + (fsize + 511) / 512 * 512;
    }
    return nullptr;
}
u64 str_len(const char* s) {
    u64 n = 0;
    while (s[n] != '\0') {
        ++n;
    }
    return n;
}
Node* find(const char* n) {
    u64 nl = str_len(n);
    if (nl == 0 || nl >= 64) {
        return nullptr;
    }
    for (Node* p = g_files; p != nullptr; p = p->next) {
        u64 i = 0;
        while (i < nl && p->name[i] == n[i]) {
            ++i;
        }
        if (i == nl && p->name[i] == '\0') {
            return p;
        }
    }
    return nullptr;
}
bool put(const char* n, const u8* src, u64 len) {
    Node* p = find(n);
    if (p == nullptr) {
        if (str_len(n) >= 64) {
            return false;
        }
        p = static_cast<Node*>(malloc(sizeof(Node)));
        if (p == nullptr) {
            return false;
        }
        u64 i = 0;
        while (n[i] != '\0') {
            p->name[i] = n[i];
            ++i;
        }
        p->name[i] = '\0';
        p->data = nullptr;
        p->len = 0;
        p->cap = 0;
        p->next = g_files;
        g_files = p;
    }
    if (len > p->cap) {
        u64 cap = len < 256 ? 256 : len;
        u8* d = static_cast<u8*>(realloc(p->data, cap));
        if (d == nullptr) {
            return false;
        }
        p->data = d;
        p->cap = cap;
    }
    for (u64 i = 0; i < len; ++i) {
        p->data[i] = src[i];
    }
    p->len = len;
    return true;
}
}
namespace shz {
int main() {
    println("[fsd] pid ", static_cast<u64>(getpid()), " serving initrd at 0x20000000");
    char req[256];
    char reply[1024];
    for (;;) {
        for (u64 i = 0; i < sizeof(req); ++i) {
            req[i] = 0;
        }
        long from = recv(0, req, sizeof(req));
        if (from <= 0) {
            continue;
        }
        if (req[0] == 'W' && req[1] == ':') {
            const char* name = req + 2;
            u64 nl = str_len(name);
            const char* p = name + nl + 1;
            u64 len = 0;
            while (*p >= '0' && *p <= '9') {
                len = len * 10 + static_cast<u64>(*p - '0');
                ++p;
            }
            const u8* payload = reinterpret_cast<const u8*>(p + 1);
            bool ok = len <= 200 && len + nl + 8 < sizeof(req) && put(name, payload, len);
            if (ok) {
                const char* ack = "OKW";
                send(static_cast<u64>(from), ack, 3);
                println("[fsd] wrote '", name, "' (", len, " bytes) from ",
                        static_cast<u64>(from));
            } else {
                const char* err = "ERR:write";
                send(static_cast<u64>(from), err, 9);
                println("[fsd] write denied '", name, "'");
            }
            continue;
        }
        u64 len = 0;
        Node* over = find(req);
        const u8* content = nullptr;
        if (over != nullptr && over->data != nullptr) {
            content = over->data;
            len = over->len;
        } else {
            content = lookup(req, &len);
        }
        if (content != nullptr && len < sizeof(reply)) {
            for (u64 i = 0; i < len; ++i) {
                reply[i] = static_cast<char>(content[i]);
            }
            send(static_cast<u64>(from), reply, static_cast<u64>(len));
            if (over != nullptr) {
                println("[fsd] served '", req, "' (", static_cast<u64>(len),
                        " bytes) from overlay to ", static_cast<u64>(from));
            } else {
                println("[fsd] served '", req, "' (", static_cast<u64>(len),
                        " bytes) to ", static_cast<u64>(from));
            }
        } else {
            const char* err = "ERR:not found";
            u64 n = 0;
            while (err[n] != '\0') {
                ++n;
            }
            send(static_cast<u64>(from), err, n);
            println("[fsd] miss '", req, "'");
        }
    }
}
}
