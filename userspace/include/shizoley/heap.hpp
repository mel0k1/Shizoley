#pragma once
#include <shizoley/types.hpp>
namespace shz {
void* malloc(u64 n);
void free(void* p);
void* calloc(u64 n, u64 sz);
void* realloc(void* p, u64 n);
}
