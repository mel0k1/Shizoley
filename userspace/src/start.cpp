#include <shizoley/syscall.hpp>
namespace shz {
int main();
[[noreturn]] void start() {
    if (syscall(Sys::abi) != 1) {
        exit(-9);
    }
    exit(main());
}
}
extern "C" [[noreturn]] __attribute__((section(".text._start"))) void _start() {
    shz::start();
}
