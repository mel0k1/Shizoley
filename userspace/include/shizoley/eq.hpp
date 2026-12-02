#pragma once
#include <shizoley/types.hpp>
namespace shz {
constexpr u32 EQ_MAGIC = 0x5A485632u;
constexpr u32 EQ_FULL = 0x80000000u;
constexpr u32 EQ_HDR = 48;
constexpr u32 EQ_ELEM_HDR = 16;
constexpr u32 EQ_NOTIFY_EVENT = 1;
constexpr u32 EQ_NOTIFY_ALERT = 2;
constexpr u32 EQ_NOTIFY_ERROR = 4;
constexpr u32 EQ_E_DROP = 1;
constexpr u32 EQ_E_CLOSED = 2;
constexpr u32 EQ_E_PROTO = 3;
constexpr u32 EQ_RIGHT_POST = 1;
constexpr u32 EQ_RIGHT_WAIT = 2;
constexpr u32 EQ_RIGHT_KICK = 4;
constexpr u32 EQ_RIGHT_LISTEN = 8;
constexpr u32 EQ_RIGHT_SIGNAL = 16;
constexpr u32 EQ_RIGHT_GRANT = 32;
constexpr u32 EQ_OP_KEY = 1;
constexpr u32 EQ_OP_BOOT = 2;
constexpr u32 EQ_OP_ERROR = 3;
constexpr u32 EQ_OP_ZMSG = 4;
constexpr u32 EQ_OP_TICK = 5;
struct EqEvent {
    u32 opcode;
    u64 sender;
    const u8* payload;
    u32 len;
};
long eq_setup(void* mem, u64 size);
long eq_post(long handle, u32 opcode, const void* data, u32 len);
long eq_wait(long handle);
long eq_alert(long handle);
long eq_kick(long handle);
long eq_listen(long handle);
long eq_tlisten(long handle);
long eq_grant(long handle, u64 pid, u32 rights);
long eq_revoke(long handle);
long eq_zpost(long handle, const void* buf, u64 len);
long eq_zmap(long handle);
long eq_zdone(long handle);
u32 eq_drive(long handle, void* base, void (*cb)(const EqEvent&));
u32 eq_errors(void* base, u32* code);
}
