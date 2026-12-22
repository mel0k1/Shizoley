<div align="center">

<img src="assets/goblin.jpg" alt="Shizoley mascot" width="300"/>

# Shizoley

**экспериментальная ОС на микроядре Paparaci**

[![ci](https://github.com/mel0k1/Shizoley/actions/workflows/ci.yml/badge.svg)](https://github.com/mel0k1/Shizoley/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![rust](https://img.shields.io/badge/rust-nightly-orange.svg)](kernel)
[![arch](https://img.shields.io/badge/arch-x86__64-informational.svg)](kernel)

</div>

## Что это

Shizoley - хобби-ОС микроядерного типа. Ядро Paparaci (Rust, no_std) держит минимум привилегированного: загрузку, таблицы страниц, прерывания, syscall-интерфейс и вход в ring 3. Драйверы, сервисы и программы живут в user mode на C++20 и общаются с ядром через узкий syscall-интерфейс на инструкции `syscall`. Название ядру дало слово «папарацци»: вместо фотографий Paparaci выдаёт page fault'ы.

```
+----------------------------+  ring 3
|      userspace (C++20)     |
|  shz runtime, init, hello  |
+----------------------------+
     | syscall / sysret |
+----------------------------+  ring 0
|    paparaci kernel (Rust)  |
| gdt/idt/pic, paging, heap, |
| процессы и user-потоки,    |
| mailbox IPC, initrd,       |
| планировщик, syscall msr,  |
| elf loader                 |
+----------------------------+
|        bootloader          |
+----------------------------+
```

## Что уже работает

- [x] загрузка через bootloader (BIOS, x86_64), вывод на VGA-текст 80x25 и COM1
- [x] GDT/TSS, IDT, PIC, таймер, клавиатура, page fault и double fault через IST
- [x] heap на freelist-аллокаторе с выравниванием, коалесценцией и честным освобождением, bitmap-аллокатор кадров
- [x] процессы со своим CR3 и user-потоками, round-robin планировщик (PIT 100 Гц)
- [x] `syscall`/`sysret` через MSR, ELF64-загрузчик с валидацией и откатом, ustar-initrd от build.rs
- [x] mailbox IPC с прямой доставкой и парковкой получателя
- [x] event queue в памяти пользователя (managarm-style): chunk-кредиты, doorbell, zero-copy подарки
- [x] capability-таблица на все объекты ядра (очереди, гости, подарки, memory-объекты): гранты, каскадный revoke, would_cycle
- [x] futex на doorbell, таймер-сервис timed, утилиты ps/kill, сервисы в ring 3: fsd (файлы из initrd), rtcd (CMOS через IOPL=3), consoled (клавиатура)
- [x] UAR/STAC-копии: #PF внутри окна копии откатывает RIP, плохой user-указатель даёт -1, а не смерть ядра
- [x] гипервизор: VMCS, EPT и VPID, unrestricted real-mode и long-mode гости, preemption timer, 2 MiB EPT-листья, MSR bitmap, vAPIC, posted interrupts за гейтом apicv
- [x] device assignment: VT-d домены, зеркалящие EPT гостя; BAR устройства мапится в EPT с EMT=UC
- [x] driver VM: гость сам программирует TX/RX-кольца e1000 и получает NIC-прерывание через posted-interrupt путь или entry-инъекцию
- [x] сеть в госте: ARP-ответчик, ICMP-эхо, UDP-эхо на порту 4242 и TCP-клиент с RTO-ретранмитами; тот же сетевой круг гоняет host-smoke под TCG в CI
- [x] memory-объекты: kernel-owned кадры шарятся между процессами по правам, ro-держатель физически не получит запись

## Структура

```
Shizoley/
├── kernel/                  # Paparaci - микроядро на Rust
│   ├── build.rs             # сборка programs/* (g++) и упаковка в ustar-initrd
│   ├── src/
│   │   ├── main.rs          # точка входа, panic handler
│   │   ├── memory.rs        # таблицы страниц, bitmap frame-аллокатор
│   │   ├── task.rs          # AddressSpace (CR3 на процесс), Process, Task, __switch
│   │   ├── sched.rs         # ready-очередь, парковка, exit, reap
│   │   ├── ipc.rs           # mailbox процессов
│   │   ├── eq.rs            # event queue в памяти пользователя, doorbell
│   │   ├── caps.rs          # universe-хэндлы: capability-таблица объектов
│   │   ├── futex.rs         # futex поверх doorbell
│   │   ├── memobj.rs        # memory-объекты (kernel-owned кадры)
│   │   ├── uar.rs           # stac/clac-копии с окном восстановления
│   │   ├── vmx.rs           # гипервизор: VMXON, VMCS, vcpu, EPT
│   │   ├── iommu.rs         # VT-d юнит и домены
│   │   ├── dma.rs           # PCI-probe, e1000, device-assignment smoke
│   │   ├── nic.rs           # host-smoke: arp+icmp+dhcp+tcp под TCG
│   │   ├── tcp.rs           # Rust-двойник гостевого TCP-автомата
│   │   ├── syscall.rs       # MSR + asm-трамплин syscall/sysret + диспетчер
│   │   ├── user.rs          # spawn процесса из initrd, вход в ring 3
│   │   └── elf.rs           # ELF64-загрузчик
│   └── x86_64-paparaci.json # кастомный target (без red zone)
├── userspace/               # окружение на C++20 (freestanding)
│   ├── include/shizoley/    # syscall ABI, io, типы
│   ├── src/                 # рантайм shz: syscall-обёртки, вывод, _start
│   ├── programs/            # init, hello, fsd, rtcd, timed, consoled,
│   │                        # ps, kill, sleeper, fuxdemo, uardemo,
│   │                        # shmdemo, shmpeer, capsdemo, capsuser,
│   │                        # gdemo, gdemo64, devd
│   └── link.ld              # фиксация образа на 0x18000000
├── docs/                    # сравнение с managarm/Veda
├── ROADMAP.md               # план улучшений
└── .github/workflows/       # CI: сборка, линт, smoke-прогон в QEMU
```

## Сборка

Нужно: `rustup` (nightly, `rust-src`, `llvm-tools-preview`), `bootimage`, `cmake`, `g++`, опционально `qemu-system-x86_64`.

```bash
rustup toolchain install nightly --profile minimal \
    --component rust-src,llvm-tools-preview,clippy,rustfmt
cargo install bootimage

cd kernel
cargo build          # проверка сборки
cargo bootimage      # загрузочный образ .bin

cmake -S userspace -B userspace/build
cmake --build userspace/build
```

Или всё сразу из корня: `make build`.

## Запуск

```bash
cd kernel && cargo run
```

Полный круг гипервизора требует KVM: `make run-kvm` (`-enable-kvm -cpu host`). Гость L2 печатает «VEDA VMX OK» в serial, devd поднимает драйвер-VM с e1000 и сетевым стеком. Под чистым TCG ядро честно рапортует `vmx unavailable` - этот graceful-путь и проверяет CI. UDP-эхо гостя на порту 4242 доступно с хоста через hostfwd: `echo hello | nc -u -w1 127.0.0.1 4242`.

При загрузке ядро поднимает heap и MSRs, `main` становится задачей 0, build.rs кладёт все `programs/*` в ustar-initrd, и планировщик стартует `init` в ring 3. init спавнит сервисы, гоняет ping-pong по mailbox и вычитывает события очереди. Page fault из ring 3 убивает только провинившуюся задачу, ядро живёт.

## Syscall ABI

Конвенция: номер в `rax`, аргументы в `rdi`, `rsi`, `rdx`, результат в `rax`.

| nr | имя | аргументы | описание |
|----|-----|-----------|----------|
| 0 | `putc` | `rdi`: символ | символ в консоль |
| 1 | `exit` | `rdi`: код | завершить поток; процесс умирает с последним потоком |
| 2 | `spawn` | `rdi`: имя, `rsi`: длина | ELF из initrd в новый процесс, возвращает pid |
| 3 | `thread_create` | `rdi`: entry, `rsi`: stack top, `rdx`: arg | user-поток в текущем процессе, возвращает tid |
| 4 | `ipc_send` | `rdi`: pid, `rsi`: buf, `rdx`: len | сообщение в mailbox или напрямую ждущему |
| 5 | `ipc_recv` | `rdi`: src (0 значит любой), `rsi`: buf, `rdx`: max | блокируется до сообщения, возвращает sender pid |
| 6 | `getpid` | - | pid текущего процесса |
| 7 | `gettid` | - | tid текущего потока |
| 8 | `eq_setup` | `rdi`: база, `rsi`: размер | зарегистрировать event queue, возвращает корневой capability-хэндл |
| 9 | `eq_post` | `rdi`: хэндл, `rsi`: opcode, `rdx`: buf, `r10`: len | элемент в очередь и doorbell (нужен POST) |
| 10 | `eq_wait` | `rdi`: хэндл | спать до doorbell (нужен WAIT), возвращает 1 события, 2 alert или 3 ошибка |
| 11 | `eq_kick` | `rdi`: хэндл | отдать chunk-кредит припаркованным постерам (KICK) |
| 12 | `initrd_size` | - | размер initrd (RO-маппинг на `0x20000000`) |
| 13 | `write` | `rdi`: buf, `rsi`: len | атомарная строка в консоль (vga и serial) |
| 14 | `kill` | `rdi`: pid | погасить все потоки процесса, возвращает 0 или -1 |
| 15 | `guest_create` | `rdi`: страницы | VMCS, EPT и окно RAM, возвращает корневой capability-хэндл гостя |
| 16 | `vcpu_run` | `rdi`: handle, `rsi`: буфер (40×u64) | войти в гостя (нужен GRUN); ядро пишет 20×u64 выхода, ring 3 перед следующим входом может переопределить GPR и инжектировать событие |
| 17 | `guest_destroy` | `rdi`: handle | освободить RAM/EPT/VMCS (GDESTROY), возвращает 0 |
| 18 | `eq_listen` | `rdi`: хэндл, `rsi`: which | сделать очередь приёмником событий ядра (LISTEN): `0` клавиатура, `1` таймер |
| 19 | `cap_grant` | `rdi`: хэндл, `rsi`: pid, `rdx`: права | дочерний capability для pid на объекте любого типа (подмножество своих бит, нужен GRANT типа), would_cycle-проверка |
| 20 | `cap_revoke` | `rdi`: хэндл | каскадно снять поддерево дериваций, возвращает число умерших хэндлов |
| 21 | `guest_map` | `rdi`: handle, `rsi`: страницы | вырастить RAM гостя (EPT и окно, GMAP), возвращает новый размер |
| 22 | `eq_alert` | `rdi`: хэндл | отменить припаркованный eq_wait (SIGNAL), возвращает 0 |
| 23 | `eq_zpost` | `rdi`: хэндл, `rsi`: buf, `rdx`: len | отдать страницы буфера очереди, возвращает capability-токен подарка (ZMAP\|ZDONE) |
| 24 | `eq_zmap` | `rdi`: handle | мапить страницы подарка по токену (ZMAP; RW, NOEXEC), возвращает va |
| 25 | `eq_zdone` | `rdi`: handle | потребить: отмапить и вернуть кадры в пул, возвращает 0 |
| 26 | `guest_mode` | `rdi`: handle, `rsi`: mode | mode 1 переписывает guest-state под long mode (GMODE), возвращает 0 |
| 27 | `guest_pi` | `rdi`: handle, `rsi`: вектор | маршрутизировать вектор хоста в posted-interrupt дескриптор гостя (GPI; 0 снимает всё), возвращает 0 |
| 28 | `ps` | `rdi`: buf, `rsi`: max записей | таблица процессов: 40-байтовые записи (pid, потоки, состояние, имя[16]) |
| 29 | `ticks` | - | счётчик PIT-тиков планировщика (100 Гц) |
| 30 | `timer_arm` | `rdi`: дедлайн в тиках | one-shot дедлайн таймер-синка (только владелец; 0 снимает), выстрел ложит OP_TICK в очередь |
| 31 | `futex_wait` | `rdi`: uaddr, `rsi`: expected | спать на слове u32, пока `*uaddr == expected`, возвращает 0 уснул, 1 не совпало или -1 |
| 32 | `futex_wake` | `rdi`: uaddr, `rsi`: n | разбудить до n ждущих этого процесса, возвращает число разбуженных |
| 33 | `guest_device_attach` | `rdi`: handle, `rsi`: sid | PCI-устройство (`bus<<8 \| dev<<3 \| fn`) в IOMMU-домен гостя (GDEV), возвращает 0 |
| 34 | `guest_device_detach` | `rdi`: handle, `rsi`: sid | вернуть устройство: его DMA фолтится (GDEV), возвращает 0 |
| 35 | `guest_mmio` | `rdi`: handle, `rsi`: sid, `rdx`: bar | memory-BAR устройства в EPT гостя identity с `EMT=UC`, зеркало в VT-d (GMAP), возвращает размер BAR |
| 36 | `shm_create` | `rdi`: страницы | kernel-owned memory object, возвращает корневой capability-токен (MMAP_R\|MMAP_W\|MGRANT) |
| 37 | `shm_map` | `rdi`: handle, `rsi`: va | мапить кадры объекта, rw или ro по правам токена, возвращает 0 |
| 38 | `shm_unmap` | `rdi`: handle | снять маппинг этого процесса, кадры остаются у объекта, возвращает 0 |
| 39 | `nic_vec` | - | хост-вектор INTx-линии NIC (0 значит нет); devd роутит его в гостя через guest_pi |
| 40 | `abi` | - | версия syscall ABI; ring-3 рантайм отказывается стартовать при несовпадении |
| 41 | `heap_grow` | `rdi`: страницы | доращить heap процесса (база `0x18600000`, лимит `0x19000000`), возвращает прежний top; на этом стоит malloc в shz |

Права на тип объекта (битмаска): очередь - `POST=1`, `WAIT=2`, `KICK=4`, `LISTEN=8`, `SIGNAL=16`, `GRANT=32`; гость - `GRUN=1`, `GMAP=2`, `GMODE=4`, `GPI=8`, `GDESTROY=16`, `GGRANT=32`, `GDEV=64`; подарок - `ZMAP=1`, `ZDONE=2`; memory-объект - `MMAP_R=1`, `MMAP_W=2`, `MGRANT=4`.

Хэндл - capability в единой таблице объектов: негадуемый токен, привязанный к процессу-держателю и указывающий на тип+id объекта ядра. Токены передаются по IPC байтами, ядро в передаче не участвует. `cap_grant` производит дочерний хэндл (подмножество бит), `cap_revoke` снимает поддерево дериваций, `would_cycle` отказывает гранту, который вернул бы право держателю предка.

Механика syscall'а: `EFER.SCE`, `STAR` (kernel `0x08`/`0x10`, user `0x18`/`0x20`), `LSTAR` на трамплин, `SFMASK` сбрасывает TF/IF/DF/IOPL/NT. Трамплин переключается на kernel-стек текущей задачи, сохраняет GPR и user RSP, вызывает диспетчер на Rust и возвращается `iretq` с реальными дескрипторами. Прерывания из ring 3 обслуживаются через `TSS.RSP0`, который планировщик ретаргетит на kernel-стек запускаемой задачи.

## История версий

- v0.9.1 - KVM поднимает L1 с `IA32_FEATURE_CONTROL=0`: Paparaci сам лочит feature-control с VMX и подгоняет CR0/CR4 под VMX fixed-MSR до `vmxon`
- v0.10.0 - VMX preemption timer (срез гостя около одного тика планировщика) и 2 MiB-листья EPT для физически непрерывных регионов
- v0.11.0 - 64-битный long-mode гость (`guest_mode`), zero-copy события `eq_zpost`/`eq_zmap`/`eq_zdone`, per-op права
- v0.12.0 - posted interrupts (PIR и virtual-interrupt delivery за гейтом apicv), universe-хэндлы как обобщение caps на любой тип
- v0.12.1 - аудит posted-interrupt пути: кодировки VMCS-полей secondary-ctl'ов и TPR-порога приведены к SDM и KVM (`0x401E`/`0x401C`)
- v0.12.2 - eq_wait перестал доверять advisory EVENT-биту (lost-wakeup невозможен), ipc_recv возвращает ошибку вместо вечной парковки, закрыты гонки eq_setup и коллапса EPT
- v0.13.0 - ps/kill-обвязка и таймер-сервис timed в ring 3 (tsleep через ps_find)
- v0.14.0 - caps на гостей и подарки, закрыта утечка RAM/EPT/VMCS при kill владельца гостя, futex поверх doorbell
- v0.15.0 - IOMMU: RSDP и DMAR, VT-d юнит с queued invalidation, домены под device assignment
- v0.16.0 - UAR/STAC-копии: окно копий с recovery-меткой, #PF из окна значит плохой указатель, а не баг ядра
- v0.17.0 - EMT=UC для BAR гостя (гостевой PAT не может сделать BAR кэшируемым), двухпроходный walker EPT
- v0.18.0 - memory-объекты: персистентные kernel-owned кадры, шарятся между процессами по capability
- v0.19.0 - driver VM: гость исполняет настоящий TX-драйвер e1000, DMA через VT-d домен
- v0.20.0 - NIC-прерывание роутится в гостя: PIR-постинг с apicv, entry-инъекция без него
- v0.21.0 - RX-кольцо гостя, ARP-ответчик и ICMP-эхо в госте, host-smoke под TCG в CI
- v0.22.0 - UDP-эхо гостя на порту 4242, DHCP-круг host-smoke, hostfwd для KVM
- v0.23.0 - TCP-клиент в госте: конечный автомат с RTO-ретранмитами и backoff, эхо через `guestfwd cmd:cat`, гость сам ARP'ит и пингует
- v0.23.1 - кодировка EPTP вернулась к SDM (memtype в битах 2:0, walk length в битах 5:3; гости снова работают под KVM), восстановлен Makefile, cppcheck-чистота devd, CI закреплён на ubuntu-24.04
- v0.24.0 - SIMD-состояние под контролем ядра: OSFXSR/OSXMMEXCPT/OSXSAVE и XCR0 (x87\|SSE\|AVX), переключение контекста через XSAVE/XRSTOR с фоллбэком на FXSAVE; юзерспейс собран с явным `-march=x86-64`, CI гоняет смок на ubuntu-24.04 и ubuntu-latest с `-cpu max`, программа simd проверяет SSE и AVX в ring 3 (закрыт #UD-шторм с переезда ubuntu-latest на 26.04); syscall 40 `abi` - версия ABI, рантайм shz отказывается стартовать при несовпадении; syscall 41 `heap_grow` и freelist-аллокатор malloc/free/calloc/realloc в shz (программа mall); fsd пишет файлы через оверлей поверх RO-initrd (запись-чтение в смоке)

Из managarm и Veda подсмотрено: UAR/STAC-копии, kernel-process data transfer, IOMMU для гостевых устройств. Подробное сравнение реализаций - `docs/managarm-veda-vs-paparaci.md`.

## Лицензия

Apache-2.0 - см. [LICENSE](LICENSE).

<details>
<summary>маскот в ascii</summary>

```

                                                     .::.                
                                                   .:#*:.                
                                                 .:*@@::.                
                                               ..*@@@@:.                 
                                              .-%@@@@@:.                
                                           .::#@@@@@@@.                 
                                         .:#@@@@@@@@@*.                 
         .:-::::..          :.  .:...::.....:*@@@@@@@@@@:.                  
          -%@%#*-::::......  ::::::=#::######@@@@@@@@#--:                   
           :*%@@@@@@@@@@@%=----:%@-:#+:+@@@@@@@@@@@%:...                    
             .:*@@@@@@@@@@@@@@@=:+%*%@%@@@+++%@@@@@@+:..                    
               .:*@@@@@@@@@@@@@@@@@@@@@@+:::::#@@@@@@%-:                    
                 .:#@@@@@@@@@@@@@@@@@@@#:#@@#=::@@@@@#:.                    
                   :-*@@@@@@@@@@@@@@@@%::::-@@-%@@@@@:.                     
                     .:@@*:::-#%@@@@@%:::::::-%@#:*@@:.                     
                     .:@@%=::-##=:#@@::::*##@@@@::#@@:.                     
                     .:@@@+:::-#@@@@@@@@@@@%##%%:+@@@=.                     
                      .-:-*%@@@@@%@@@@@@@@:...+**#@@@-.                     
                    ::=@@@@@@%-:::@@@@@@@=:%-:%@@@@@#.                      
                 .::***+=-::=+#=:%%%%%##=:@@@@@@@%*::                       
                          .-@@@=:::::::-+%@@@@@@-:.                         
                           .:-%@**-++-**%@@#+::..                           
                             ..=*::-+*-=-:..                                
                               =*:::+*                                      
                              :+=:::+*                                      
                             =*=:::=**                                      
                            **+=+:-*+                                       
                           :**=:+**=                                        
                                =+.                                         
```

</details>

<div align="center">

# Shizoley (EN)

</div>

Shizoley is a hobby operating system on a microkernel design. The Paparaci kernel (Rust, no_std) keeps the privileged core: boot, paging, interrupts, the syscall interface and the ring 3 entry. Drivers, services and programs are a C++20 userspace running in user mode and talking to the kernel through the `syscall` instruction.

Status: per-process CR3 address spaces and threads, round-robin preemption, ELF loader, ustar initrd, mailbox IPC, a managarm-style event queue with zero-copy gifts, one capability table for every kernel object kind, futex over the doorbell, ring-3 services, UAR/STAC copies with fault recovery, a hypervisor (VMCS, EPT, VPID, long-mode guests, posted interrupts), device assignment through VT-d, and guest networking (ARP, ICMP, UDP echo, a TCP client with RTO retransmissions) proven by a host smoke under TCG in CI.

```bash
cd kernel && cargo bootimage        # bootable image
cmake -S userspace -B userspace/build && cmake --build userspace/build
cd kernel && cargo run              # TCG; make run-kvm for the full VMX round
```

The syscall ABI, the capability model and the hypervisor details are documented in the Russian section above. `docs/managarm-veda-vs-paparaci.md` compares this implementation with managarm and Veda. `ROADMAP.md` lists what comes next.

Apache-2.0 - see [LICENSE](LICENSE).
