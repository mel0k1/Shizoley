# hypervisor track (vmx)

## Что это

Гость изолирован Intel VMX: корневой режим ядра запускает гостевые процессоры
через `vmlaunch`/`vmresume`, память гостей — через 4-уровневый EPT, устройства —
через passthrough с IOMMU-доменом, прерывания — posted interrupts (VID/APICv),
тайм-слайс — VMX preempt timer.

Ключевые файлы:

| Файл | Содержимое |
| --- | --- |
| `kernel/src/vmx.rs` | VMXON/VMCS/EPT/vmlaunch, exit-декодер, реестр гостей |
| `kernel/src/iommu.rs` | домены IOMMU, зеркалящие EPT гостя |
| `kernel/src/syscall.rs` | syscalls 15/16/17/21/26/27/33/34/35 |
| `userspace/programs/gdemo` | real-mode гость: VMCALL, inject, posted irq, VGA |
| `userspace/programs/gdemo64` | long-mode гость |

## Владение кадрами (модель acb6621)

Все кадры гостя (RAM, EPT-таблицы, VMCS, PI-дескриптор) берутся из bitmap-пула
`memory::alloc_frame`; `build_guest_ept` строит всё or-all-nothing и полная
teardown-ветка (`guest_destroy`/`close_process`) возвращает кадры в пул.
User-окно гостя (`GUEST_WINDOW`) мапится с `BIT_9`, чтобы teardown процесса и
zcopy никогда не трогали гостевые кадры. Инвариант проверяется selftest'ом:
`[vmx] selftest dry: walk ok, N frames back in the pool` — сколько аллоцировано,
столько и освобождено.

## Что проверено в CI (TCG, без VMX)

QEMU TCG не эмулирует VMX, KVM/HVF в CI нет. Поэтому в CI гоняется сухой
selftest (`vmx::init` при отсутствии VMX): построение гостя на 256 страниц,
верификация EPT-структуры (все RAM-листья + APIC-регион) и teardown с проверкой
освобождения. Грепсы CI ждут отказ `guest_create` (`[gdemo] vmx unavailable`)
— так и должно быть без VMX.

## Запуск с реальным vmlaunch

Нужен процессор с VMX + EPT и хост без загруженного KVM (либо гость QEMU под
KVM с nested VMX на CPU с enabled nested).

```bash
# 1. разрешить VMX в feature control (если BIOS не залочил):
sudo modprobe msr && wrmsr -a 0x3a 5        # lock + VMX-on-outside + VMX-on
# 2. запуск без KVM (ядро само включает VMX):
qemu-system-x86_64 -machine q35 -cpu max,la57=off \
  -enable-kvm   # или без него, если CPU с VMX отдаётся VM напрямую
  -device intel-iommu,intremap=off -device e1000,netdev=n0 \
  -netdev user,id=n0,hostfwd=udp:127.0.0.1:4242-10.0.2.99:4242,guestfwd=tcp:10.0.2.100:7-cmd:cat \
  -drive format=raw,file=kernel/target/x86_64-paparaci/debug/bootimage-paparaci.bin \
  -display none -serial stdio -no-reboot -no-shutdown
# 3. ожидаемо в serial:
# [vmx] on: rev {:#x} ept true urg true msrbm true ... — guest_create/vcpu_run armed
# [gdemo] guest 0 created (vmcs+ept+1MiB)
# [gdemo] exit reason ... rip ...; posted: N int 0x20 deliveries via vid
# [gdemo] guest says: 'VEDA VMX OK'
# [gdemo] guest destroyed, frames back in the pool
```

Если `[vmx] on: ... but ept false ept_cap false urg false — guests disabled` —
CPU слишком старый (нужен EPT + unrestricted guest, с 2010 г. всё есть).

## Известные ловушки

- **Entry-контролы**: в real-mode entry нельзя ставить bit 15 (guest IA-32e) —
  это делает только `apply_long_mode` (guest_mode syscall 26).
- **EPTP**: walk length 3 (4 уровня) + memtype WB (6 << 3) — перепутанные
  операнды здесь ловятся как VM-entry failure «invalid EPTP».
- **CR0/CR4 fixed**: у гостя `CR0.PE=0` в real mode, `CR4.VMXE=1` (fixed0),
  PCIDE=0; mask/shadow уже настроены в `setup_vmcs`.
- **RCTL-flush окно** (актуально для passthrough e1000): ~1с виртуального
  времени после записи RCTL пакеты slirp теряет — см. netd-handoff v3.
- **VMX feature control**: если BIOS залочил MSR 0x3A без VMX-бита,
  `enter_root` отказывает с «feature control locked without vmx (bios)».

## Статус (2026-12-23)

- TCG: selftest dry green ×2, smoke green ×2, greps CI в порядке.
- Железо: vmlaunch-путь готов (`vmx_launch_asm` + `vmx_exit_stub` +
  `vmx_after_exit`), но не гонялся — песочница без VMX-хоста. Первый реальный
  прогон делается по чек-листу выше; при `vmfail` смотреть
  `VM_INSTRUCTION_ERROR` в строке `[vmx] launch/resume failed`.
