#include <shizoley/eq.hpp>
#include <shizoley/heap.hpp>
#include <shizoley/io.hpp>
#include <shizoley/syscall.hpp>
#include <shizoley/types.hpp>
using namespace shz;
namespace {
constexpr u8 GW_IP[4] = {10, 0, 2, 2};
constexpr u8 DHCP_XID[4] = {0x53, 0x48, 0x5A, 0x01};
constexpr u8 BCAST[6] = {255, 255, 255, 255, 255, 255};
constexpr u8 ZEROS[4] = {0, 0, 0, 0};
constexpr int MAXCONN = 16;
constexpr u16 SRC_PORT = 0xC350;
constexpr u16 MSS = 1460;
static unsigned char eqmem[48 + 8 * 512] __attribute__((aligned(8)));
static unsigned char rxstack[8192] __attribute__((aligned(16)));
long g_q;
u8 g_mac[6];
u8 g_ip[4];
u8 g_gw_mac[6];
bool g_have_ip;
bool g_have_gw;
u64 g_lease_tick;
u64 g_discovers;
u64 g_rxf;
void hex_of(char* buf, u64 v, int digits) {
    static const char hx[] = "0123456789abcdef";
    for (int i = 0; i < digits; ++i) {
        buf[i] = hx[(v >> (4 * (digits - 1 - i))) & 0xF];
    }
}
const char* ip_str(const u8* p) {
    static char b[16];
    int n = 0;
    for (int i = 0; i < 4; ++i) {
        int v = p[i];
        if (v >= 100) {
            b[n++] = static_cast<char>('0' + v / 100);
        }
        if (v >= 10) {
            b[n++] = static_cast<char>('0' + (v / 10) % 10);
        }
        b[n++] = static_cast<char>('0' + v % 10);
        b[n++] = '.';
    }
    b[n - 1] = '\0';
    return b;
}
const char* mac_str(const u8* m) {
    static char b[18];
    for (int i = 0; i < 6; ++i) {
        hex_of(b + i * 3, m[i], 2);
        b[i * 3 + 2] = ':';
    }
    b[17] = '\0';
    return b;
}
u16 checksum(const u8* p, u64 n) {
    u32 s = 0;
    u64 i = 0;
    while (i + 1 < n) {
        s += (static_cast<u32>(p[i]) << 8) | p[i + 1];
        i += 2;
    }
    if (i < n) {
        s += static_cast<u32>(p[i]) << 8;
    }
    while (s > 0xFFFF) {
        s = (s & 0xFFFF) + (s >> 16);
    }
    return static_cast<u16>(~s);
}
void le64b(u8* p, u64 v) {
    for (int i = 0; i < 8; ++i) {
        p[i] = static_cast<u8>(v >> (8 * i));
    }
}
u64 ld64b(const u8* p) {
    u64 v = 0;
    for (int i = 7; i >= 0; --i) {
        v = (v << 8) | p[i];
    }
    return v;
}
void eth_hdr(u8* f, const u8* dst, u16 etype) {
    for (int i = 0; i < 6; ++i) {
        f[i] = dst[i];
        f[6 + i] = g_mac[i];
    }
    f[12] = static_cast<u8>(etype >> 8);
    f[13] = static_cast<u8>(etype);
}
void ip_hdr(u8* f, u8 proto, u16 total, const u8* src, const u8* dst) {
    f[14] = 0x45;
    f[15] = 0;
    f[16] = static_cast<u8>(total >> 8);
    f[17] = static_cast<u8>(total);
    f[22] = 64;
    f[23] = proto;
    for (int i = 0; i < 4; ++i) {
        f[26 + i] = src[i];
        f[30 + i] = dst[i];
    }
    u16 c = checksum(f + 14, 20);
    f[24] = static_cast<u8>(c >> 8);
    f[25] = static_cast<u8>(c);
}
enum ConnState {
    CS_SYNSENT = 1,
    CS_EST = 2,
    CS_FINW1 = 3,
    CS_FINW2 = 4,
    CS_TWAIT = 5,
    CS_DEAD = 6,
};
struct Conn {
    u64 handle;
    u32 iss;
    u32 snd_una;
    u32 snd_nxt;
    u32 rcv_nxt;
    u8 state;
    bool used;
    u8 dst_ip[4];
    u16 dst_port;
    u64 rto_at;
    u8 rtx;
    u8* send_buf;
    u64 send_len;
    u64 send_off;
    u8* recv_buf;
    u64 recv_cap;
    u64 recv_len;
    bool fin_sent;
    bool fin_seen;
    u64 peer_pid;
};
static Conn g_conn[MAXCONN];
Conn* conn_find(u64 h) {
    for (int i = 0; i < MAXCONN; ++i) {
        if (g_conn[i].used && g_conn[i].handle == h) {
            return &g_conn[i];
        }
    }
    return nullptr;
}
u64 conn_alloc() {
    for (int i = 0; i < MAXCONN; ++i) {
        if (g_conn[i].used) {
            continue;
        }
        for (int t = 0; t < 64; ++t) {
            u64 h = net_rng();
            if (h != 0 && conn_find(h) == nullptr) {
                Conn* c = &g_conn[i];
                c->used = true;
                c->handle = h;
                c->state = 0;
                c->send_buf = nullptr;
                c->recv_buf = nullptr;
                c->send_len = 0;
                c->send_off = 0;
                c->recv_len = 0;
                c->fin_sent = false;
                c->fin_seen = false;
                c->rtx = 0;
                return h;
            }
        }
    }
    return 0;
}
void conn_free(Conn* c) {
    if (c->send_buf != nullptr) {
        free(c->send_buf);
    }
    if (c->recv_buf != nullptr) {
        free(c->recv_buf);
    }
    c->used = false;
    c->handle = 0;
}
void tcp_seg(Conn* c, u8 flags, const u8* data, u16 n, u32 seq, bool with_mss) {
    u8 f[1536];
    for (u64 i = 0; i < 34 + 60; ++i) {
        f[i] = 0;
    }
    eth_hdr(f, g_have_gw ? g_gw_mac : BCAST, 0x0800);
    u8 doff = with_mss ? 6 : 5;
    u16 ip_total = static_cast<u16>(20 + doff * 4 + n);
    ip_hdr(f, 6, ip_total, g_have_ip ? g_ip : ZEROS, c->dst_ip);
    f[34] = static_cast<u8>(SRC_PORT >> 8);
    f[35] = static_cast<u8>(SRC_PORT);
    f[36] = static_cast<u8>(c->dst_port >> 8);
    f[37] = static_cast<u8>(c->dst_port);
    f[38] = static_cast<u8>(seq >> 24);
    f[39] = static_cast<u8>(seq >> 16);
    f[40] = static_cast<u8>(seq >> 8);
    f[41] = static_cast<u8>(seq);
    f[42] = static_cast<u8>(c->rcv_nxt >> 24);
    f[43] = static_cast<u8>(c->rcv_nxt >> 16);
    f[44] = static_cast<u8>(c->rcv_nxt >> 8);
    f[45] = static_cast<u8>(c->rcv_nxt);
    f[46] = static_cast<u8>(doff << 4);
    f[47] = flags;
    f[48] = static_cast<u8>(4096 >> 8);
    f[49] = static_cast<u8>(4096);
    if (with_mss) {
        f[54] = 2;
        f[55] = 4;
        f[56] = static_cast<u8>(MSS >> 8);
        f[57] = static_cast<u8>(MSS);
    }
    u64 th = static_cast<u64>(doff) * 4;
    for (u16 i = 0; i < n; ++i) {
        f[34 + th + i] = data[i];
    }
    u32 s = 0;
    s += (static_cast<u32>(g_ip[0]) << 8) | g_ip[1];
    s += (static_cast<u32>(g_ip[2]) << 8) | g_ip[3];
    s += (static_cast<u32>(c->dst_ip[0]) << 8) | c->dst_ip[1];
    s += (static_cast<u32>(c->dst_ip[2]) << 8) | c->dst_ip[3];
    s += 6;
    s += doff * 4 + n;
    const u8* tcp = f + 34;
    u64 tn = th + n;
    u64 i = 0;
    while (i + 1 < tn) {
        s += (static_cast<u32>(tcp[i]) << 8) | tcp[i + 1];
        i += 2;
    }
    if (i < tn) {
        s += static_cast<u32>(tcp[i]) << 8;
    }
    while (s > 0xFFFF) {
        s = (s & 0xFFFF) + (s >> 16);
    }
    u16 ck = static_cast<u16>(~s);
    f[50] = static_cast<u8>(ck >> 8);
    f[51] = static_cast<u8>(ck);
    nic_tx(f, 34 + th + n);
}
void tcp_syn(Conn* c) {
    c->iss = static_cast<u32>(net_rng() >> 32) | 1;
    c->snd_una = c->iss;
    c->snd_nxt = c->iss + 1;
    c->rcv_nxt = 0;
    c->state = CS_SYNSENT;
    c->rtx = 0;
    c->rto_at = ticks() + 30;
    tcp_seg(c, 0x02, nullptr, 0, c->iss, true);
}
void tcp_pump(Conn* c) {
    if (c->state != CS_EST || c->fin_sent) {
        return;
    }
    while (c->send_off < c->send_len) {
        u64 n = c->send_len - c->send_off;
        if (n > MSS) {
            n = MSS;
        }
        u32 seq = c->snd_una + static_cast<u32>(c->send_off);
        tcp_seg(c, 0x10, c->send_buf + c->send_off, static_cast<u16>(n), seq, false);
        c->send_off += n;
        c->snd_nxt += static_cast<u32>(n);
    }
}
void tcp_retransmit(Conn* c) {
    u32 now = ticks();
    if (c->state == CS_SYNSENT) {
        if (++c->rtx > 4) {
            c->state = CS_DEAD;
            return;
        }
        c->rto_at = now + 30 * (1u << c->rtx);
        tcp_seg(c, 0x02, nullptr, 0, c->iss, true);
        return;
    }
    if (c->state == CS_FINW1) {
        if (++c->rtx > 4) {
            c->state = CS_DEAD;
            return;
        }
        c->rto_at = now + 30 * (1u << c->rtx);
        tcp_seg(c, 0x11, nullptr, 0, c->snd_nxt, false);
        return;
    }
    if (c->state == CS_EST && c->snd_una < c->snd_nxt) {
        if (++c->rtx > 4) {
            c->state = CS_DEAD;
            return;
        }
        c->rto_at = now + 30 * (1u << c->rtx);
        u64 off = static_cast<u64>(c->snd_nxt - c->snd_una);
        if (off >= c->send_len) {
            return;
        }
        u64 n = c->send_len - off;
        if (n > MSS) {
            n = MSS;
        }
        tcp_seg(c, 0x10, c->send_buf + off, static_cast<u16>(n), c->snd_una, false);
    }
}
void tcp_input(Conn* c, const u8* pkt, u64 len, u64 ihl) {
    if (len < 14 + ihl + 20) {
        return;
    }
    u64 t = 14 + ihl;
    u32 seq = (static_cast<u32>(pkt[t + 4]) << 24) | (static_cast<u32>(pkt[t + 5]) << 16)
        | (static_cast<u32>(pkt[t + 6]) << 8) | pkt[t + 7];
    u32 ack = (static_cast<u32>(pkt[t + 8]) << 24) | (static_cast<u32>(pkt[t + 9]) << 16)
        | (static_cast<u32>(pkt[t + 10]) << 8) | pkt[t + 11];
    u8 flags = pkt[t + 13];
    u8 doff = (pkt[t + 12] >> 4) * 4;
    u16 ip_total = (static_cast<u16>(pkt[16]) << 8) | pkt[17];
    u64 plen = static_cast<u64>(ip_total) - ihl - doff;
    if (c->state == CS_SYNSENT && (flags & 0x12) == 0x12 && ack == c->iss + 1) {
        c->snd_una = c->iss + 1;
        c->snd_nxt = c->iss + 1;
        c->rcv_nxt = seq + 1;
        c->state = CS_EST;
        c->rtx = 0;
        c->rto_at = ticks() + 30;
        tcp_seg(c, 0x10, nullptr, 0, c->snd_nxt, false);
        tcp_pump(c);
        return;
    }
    if (c->state == CS_EST || c->state == CS_FINW1 || c->state == CS_FINW2) {
        if ((flags & 0x10) != 0 && ack > c->snd_una && ack <= c->snd_nxt) {
            c->snd_una = ack;
            c->rtx = 0;
        }
        if (plen > 0 && seq == c->rcv_nxt) {
            u64 space = c->recv_cap - c->recv_len;
            u64 take = plen < space ? plen : space;
            for (u64 i = 0; i < take; ++i) {
                c->recv_buf[c->recv_len + i] = pkt[t + doff + i];
            }
            c->recv_len += take;
            c->rcv_nxt += static_cast<u32>(plen);
            tcp_seg(c, 0x10, nullptr, 0, c->snd_nxt, false);
        }
        if (c->state == CS_FINW1 && c->snd_una == c->snd_nxt) {
            c->state = CS_FINW2;
        }
        if ((flags & 0x01) != 0) {
            c->fin_seen = true;
            c->rcv_nxt = seq + static_cast<u32>(plen) + 1;
            tcp_seg(c, 0x10, nullptr, 0, c->snd_nxt, false);
            if (c->state == CS_FINW1 || c->state == CS_FINW2) {
                c->state = CS_TWAIT;
            }
        }
    }
}
void handle_arp(const u8* pkt, u64 len) {
    if (len < 42) {
        return;
    }
    bool reply = pkt[20] == 0 && pkt[21] == 2;
    bool request = pkt[20] == 0 && pkt[21] == 1;
    if (reply && pkt[28] == GW_IP[0] && pkt[29] == GW_IP[1] && pkt[30] == GW_IP[2]
        && pkt[31] == GW_IP[3]) {
        for (int i = 0; i < 6; ++i) {
            g_gw_mac[i] = pkt[22 + i];
        }
        g_have_gw = true;
        println("[netd] gateway 10.0.2.2 at ", mac_str(g_gw_mac));
        return;
    }
    if (request && g_have_ip && pkt[38] == g_ip[0] && pkt[39] == g_ip[1]
        && pkt[40] == g_ip[2] && pkt[41] == g_ip[3]) {
        u8 r[42];
        for (u64 i = 0; i < sizeof(r); ++i) {
            r[i] = 0;
        }
        for (int i = 0; i < 6; ++i) {
            r[i] = pkt[22 + i];
            r[6 + i] = g_mac[i];
            r[22 + i] = g_mac[i];
        }
        r[12] = 0x08;
        r[13] = 0x06;
        r[14] = 0;
        r[15] = 1;
        r[16] = 8;
        r[17] = 0;
        r[18] = 6;
        r[19] = 4;
        r[20] = 0;
        r[21] = 2;
        r[28] = g_ip[0];
        r[29] = g_ip[1];
        r[30] = g_ip[2];
        r[31] = g_ip[3];
        r[32] = pkt[38];
        r[33] = pkt[39];
        r[34] = pkt[40];
        r[35] = pkt[41];
        nic_tx(r, sizeof(r));
    }
}
void note_lease(const u8* offer) {
    g_ip[0] = offer[0];
    g_ip[1] = offer[1];
    g_ip[2] = offer[2];
    g_ip[3] = offer[3];
    g_have_ip = true;
    g_lease_tick = ticks();
    println("[netd] lease ", ip_str(g_ip), " (dhcp ok)");
}
void handle_dhcp(const u8* pkt, u64 len, u64 ihl) {
    u64 b = 14 + ihl + 8;
    if (len < b + 240) {
        return;
    }
    u16 sport = (static_cast<u16>(pkt[14 + ihl]) << 8) | pkt[14 + ihl + 1];
    u16 dport = (static_cast<u16>(pkt[14 + ihl + 2]) << 8) | pkt[14 + ihl + 3];
    if (sport != 67 || dport != 68 || pkt[b] != 2) {
        return;
    }
    if (pkt[b + 4] != DHCP_XID[0] || pkt[b + 5] != DHCP_XID[1] || pkt[b + 6] != DHCP_XID[2]
        || pkt[b + 7] != DHCP_XID[3]) {
        return;
    }
    if (pkt[b + 236] != 99 || pkt[b + 237] != 130 || pkt[b + 238] != 83 || pkt[b + 239] != 99) {
        return;
    }
    u8 offer[4] = {pkt[b + 16], pkt[b + 17], pkt[b + 18], pkt[b + 19]};
    bool ack = false;
    u64 i = b + 240;
    while (i + 1 < len) {
        u8 code = pkt[i];
        if (code == 0) {
            ++i;
            continue;
        }
        if (code == 255) {
            break;
        }
        u8 l = pkt[i + 1];
        if (code == 53 && l == 1 && pkt[i + 2] == 2) {
            ack = true;
        }
        i += 2 + l;
    }
    if (ack && !g_have_ip) {
        note_lease(offer);
    }
}
void handle_icmp(const u8* pkt, u64 len, u64 ihl) {
    if (pkt[14 + ihl] != 8) {
        return;
    }
    u64 ic = 14 + ihl;
    u64 plen = len - ic;
    if (plen > 1472) {
        plen = 1472;
    }
    u8 f[1536];
    for (u64 i = 0; i < sizeof(f); ++i) {
        f[i] = 0;
    }
    eth_hdr(f, pkt + 6, 0x0800);
    ip_hdr(f, 1, static_cast<u16>(20 + plen), g_ip, pkt + 26);
    for (u64 i = 0; i < plen; ++i) {
        f[ic + i] = pkt[ic + i];
    }
    f[ic] = 0;
    u16 c = checksum(f + ic, plen);
    f[ic + 2] = static_cast<u8>(c >> 8);
    f[ic + 3] = static_cast<u8>(c);
    nic_tx(f, ic + plen);
}
void handle_rx(const u8* pkt, u64 len) {
    if (len < 14) {
        return;
    }
    u16 etype = (static_cast<u16>(pkt[12]) << 8) | pkt[13];
    if (g_rxf < 6) {
        ++g_rxf;
        println("[netd] rx ", static_cast<u64>(g_rxf), ": len ", len, " etype 0x",
                static_cast<u64>(etype));
    }
    if (etype == 0x0806) {
        handle_arp(pkt, len);
        return;
    }
    if (etype != 0x0800 || len < 34 || pkt[14] != 0x45) {
        return;
    }
    u64 ihl = static_cast<u64>(pkt[14] & 0xF) * 4;
    if (ihl < 20 || len < 14 + ihl + 8) {
        return;
    }
    u8 proto = pkt[14 + 9];
    if (proto == 17) {
        handle_dhcp(pkt, len, ihl);
    } else if (proto == 1) {
        handle_icmp(pkt, len, ihl);
    } else if (proto == 6) {
        u64 t = 14 + ihl;
        if (len < t + 20) {
            return;
        }
        u16 dport = (static_cast<u16>(pkt[t + 2]) << 8) | pkt[t + 3];
        if (dport != SRC_PORT) {
            return;
        }
        for (int i = 0; i < MAXCONN; ++i) {
            if (g_conn[i].used && g_conn[i].state != 0 && g_conn[i].state != CS_DEAD) {
                tcp_input(&g_conn[i], pkt, len, ihl);
            }
        }
    }
}
void send_dhcp_discover() {
    u8 f[300];
    for (u64 i = 0; i < sizeof(f); ++i) {
        f[i] = 0;
    }
    eth_hdr(f, BCAST, 0x0800);
    ip_hdr(f, 17, 272, ZEROS, BCAST);
    f[34] = 0;
    f[35] = 68;
    f[36] = 0;
    f[37] = 67;
    f[38] = 0;
    f[39] = 252;
    u64 b = 42;
    f[b] = 1;
    f[b + 1] = 1;
    f[b + 2] = 6;
    f[b + 4] = DHCP_XID[0];
    f[b + 5] = DHCP_XID[1];
    f[b + 6] = DHCP_XID[2];
    f[b + 7] = DHCP_XID[3];
    f[b + 10] = 0x80;
    for (int i = 0; i < 6; ++i) {
        f[b + 28 + i] = g_mac[i];
    }
    f[b + 236] = 99;
    f[b + 237] = 130;
    f[b + 238] = 83;
    f[b + 239] = 99;
    f[b + 240] = 53;
    f[b + 241] = 1;
    f[b + 242] = 1;
    f[b + 243] = 61;
    f[b + 244] = 7;
    f[b + 245] = 1;
    for (int i = 0; i < 6; ++i) {
        f[b + 246 + i] = g_mac[i];
    }
    f[b + 252] = 255;
    ++g_discovers;
    if (nic_tx(f, sizeof(f)) != static_cast<long>(sizeof(f))) {
        println("[netd] discover tx failed (", static_cast<u64>(g_discovers), ")");
    }
}
void send_arp_request() {
    u8 f[42];
    for (u64 i = 0; i < sizeof(f); ++i) {
        f[i] = 0;
    }
    eth_hdr(f, BCAST, 0x0806);
    f[14] = 0;
    f[15] = 1;
    f[16] = 8;
    f[17] = 0;
    f[18] = 6;
    f[19] = 4;
    f[20] = 0;
    f[21] = 1;
    for (int i = 0; i < 6; ++i) {
        f[22 + i] = g_mac[i];
    }
    f[28] = g_ip[0];
    f[29] = g_ip[1];
    f[30] = g_ip[2];
    f[31] = g_ip[3];
    f[38] = GW_IP[0];
    f[39] = GW_IP[1];
    f[40] = GW_IP[2];
    f[41] = GW_IP[3];
    nic_tx(f, sizeof(f));
}
void reply_ok(u64 pid, const char* tag) {
    u8 r[4];
    r[0] = 'O';
    r[1] = 'K';
    r[2] = tag[0];
    r[3] = tag[1];
    send(pid, r, 4);
}
void reply_err(u64 pid) {
    const char* e = "ERR";
    send(pid, e, 3);
}
void on_event(const EqEvent& ev) {
    if (ev.opcode == EQ_OP_BOOT) {
        return;
    }
    for (int i = 0; i < MAXCONN; ++i) {
        Conn* c = &g_conn[i];
        if (!c->used || c->state == 0 || c->state == CS_DEAD) {
            continue;
        }
        if (ticks() >= c->rto_at) {
            tcp_retransmit(c);
        }
    }
}
extern "C" void rx_thread(u64) {
    u8 pkt[1536];
    for (;;) {
        eq_drive(g_q, eqmem, on_event);
        long n;
        do {
            n = nic_rx(pkt, sizeof(pkt));
            if (n > 0) {
                handle_rx(pkt, static_cast<u64>(n));
            }
        } while (n > 0);
        if (!g_have_ip) {
            if (g_discovers == 0 || ticks() > g_lease_tick + 100) {
                g_lease_tick = ticks();
                send_dhcp_discover();
            }
        } else if (!g_have_gw) {
            send_arp_request();
        }
        eq_wait(g_q);
    }
}
void serve_connect(u64 pid, const u8* req) {
    if (!g_have_ip || !g_have_gw) {
        reply_err(pid);
        return;
    }
    u64 h = conn_alloc();
    if (h == 0) {
        reply_err(pid);
        return;
    }
    Conn* c = conn_find(h);
    c->dst_ip[0] = req[3];
    c->dst_ip[1] = req[4];
    c->dst_ip[2] = req[5];
    c->dst_ip[3] = req[6];
    c->dst_port = (static_cast<u16>(req[7]) << 8) | req[8];
    c->peer_pid = pid;
    c->recv_cap = 4096;
    c->recv_buf = static_cast<u8*>(malloc(c->recv_cap));
    if (c->recv_buf == nullptr) {
        conn_free(c);
        reply_err(pid);
        return;
    }
    tcp_syn(c);
    u8 r[12];
    r[0] = 'O';
    r[1] = 'K';
    r[2] = 'C';
    r[3] = 'N';
    le64b(r + 4, h);
    send(pid, r, 12);
    println("[netd] socket ", h, " -> ", ip_str(c->dst_ip), ":",
            static_cast<u64>(c->dst_port));
}
void serve_send(u64 pid, const u8* req) {
    u64 h = ld64b(req + 3);
    u64 n = ld64b(req + 11);
    Conn* c = conn_find(h);
    if (c == nullptr || c->state != CS_EST || n == 0 || n > 4096) {
        reply_err(pid);
        return;
    }
    c->send_buf = static_cast<u8*>(malloc(n));
    if (c->send_buf == nullptr) {
        reply_err(pid);
        return;
    }
    for (u64 i = 0; i < n; ++i) {
        c->send_buf[i] = req[19 + i];
    }
    c->send_len = n;
    c->send_off = 0;
    tcp_pump(c);
    reply_ok(pid, "SD");
}
void serve_recv(u64 pid, const u8* req) {
    u64 h = ld64b(req + 3);
    Conn* c = conn_find(h);
    if (c == nullptr) {
        reply_err(pid);
        return;
    }
    u8 r[4096 + 8];
    u64 n = c->recv_len;
    if (n > 4096) {
        n = 4096;
    }
    r[0] = 'D';
    r[1] = 'T';
    r[2] = static_cast<u8>(n >> 8);
    r[3] = static_cast<u8>(n);
    for (u64 i = 0; i < n; ++i) {
        r[4 + i] = c->recv_buf[i];
    }
    c->recv_len = 0;
    send(pid, r, 4 + n);
}
void serve_close(u64 pid, const u8* req) {
    u64 h = ld64b(req + 3);
    Conn* c = conn_find(h);
    if (c == nullptr) {
        reply_err(pid);
        return;
    }
    if (c->state == CS_EST && !c->fin_sent) {
        c->fin_sent = true;
        c->state = CS_FINW1;
        c->rto_at = ticks() + 30;
        tcp_seg(c, 0x11, nullptr, 0, c->snd_nxt, false);
    }
    conn_free(c);
    reply_ok(pid, "CL");
}
void serve_status(u64 pid) {
    u8 r[8];
    r[0] = g_have_ip ? 'U' : 'D';
    r[1] = 'P';
    le64b(r + 2, g_have_ip ? ticks() - g_lease_tick : 0);
    send(pid, r, 8);
}
}
namespace shz {
int main() {
    println("[netd] pid ", static_cast<u64>(getpid()), ": network daemon up");
    eqmem[4] = 0x00;
    eqmem[5] = 0x02;
    eqmem[8] = 8;
    g_q = eq_setup(eqmem, sizeof(eqmem));
    if (g_q < 0) {
        println("[netd] eq_setup failed");
        return 1;
    }
    if (net_attach(g_q) != 0) {
        println("[netd] net attach failed");
        return 1;
    }
    println("[netd] e1000 attached (pid ", static_cast<u64>(getpid()), ")");
    if (net_mac(g_mac) != 0) {
        println("[netd] mac fetch failed");
    }
    thread_create(rx_thread, rxstack + sizeof(rxstack), 0);
    u8 req[4096 + 16];
    for (;;) {
        for (u64 i = 0; i < sizeof(req); ++i) {
            req[i] = 0;
        }
        long from = recv(0, req, sizeof(req));
        if (from <= 0) {
            continue;
        }
        u64 pid = static_cast<u64>(from);
        if (req[0] == 'N' && req[1] == 'C') {
            serve_connect(pid, req);
        } else if (req[0] == 'N' && req[1] == 'S') {
            serve_send(pid, req);
        } else if (req[0] == 'N' && req[1] == 'R') {
            serve_recv(pid, req);
        } else if (req[0] == 'N' && req[1] == 'X') {
            serve_close(pid, req);
        } else if (req[0] == 'N' && req[1] == 'Q') {
            serve_status(pid);
        } else {
            reply_err(pid);
        }
    }
}
}
