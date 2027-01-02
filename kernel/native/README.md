# AGI Kernel 0.3

A small x86-64 kernel written entirely in AGILANG and built by the AGILANG
compiler alone: no C, assembly files, GCC or linker. It boots on BIOS and UEFI,
protects its memory, runs isolated programs and has a shell. It is tested in
QEMU only.

## Build and run

```sh
cargo build --release -p agilang-native-cli
target/release/agilang build kernel/native/kernel.agi --target x86_64-kernel \
    -o kernel.elf --with kernel/native/user/hello.agi
qemu-system-x86_64 -m 64 -nic none -kernel kernel.elf
```

`--with` puts a program inside the kernel; repeat it for more. `build.sh` does
this for the three programs in `user/`.

To start a computer from a disc or USB stick, a boot loader has to load the
kernel. If GRUB's tools are installed, `build.sh` also makes an ISO with it:

```sh
sudo apt-get install grub-pc-bin grub-efi-amd64-bin grub-common xorriso mtools qemu-system-x86 seabios ovmf
bash kernel/native/build.sh
bash kernel/native/test.sh          # or: test.sh direct, test.sh bios, test.sh uefi
```

Try it with a window, a keyboard and a 4 MiB disk:

```sh
truncate -s 4M disk.img
qemu-system-x86_64 -m 64 -nic none -drive file=disk.img,format=raw,if=ide \
    -kernel kernel/native/build/kernel.elf
```

Type `help`. `format ERASE` destroys whatever is on the first IDE disk. The
kernel never writes to a disk that it has not formatted.

## What it does

- **Crashes:** all CPU exceptions are caught. A faulty program is stopped and
  its memory reclaimed; a fault in kernel code prints a report and halts.
  Double faults use a separate stack, so stack overflow is reported too.
- **Memory:** pages come from the boot loader's memory map (up to 4 GiB) and can
  be freed; double frees are refused. Code is read-only, data cannot run,
  address 0 and stack guards are unmapped. SMEP and SMAP are used if present.
- **Tasks:** 16 slots, 100 Hz preemptive round robin, sleep, exit codes.
- **Programs:** ring 3, each with its own address space. System calls: print,
  exit, sleep and uptime.
- **Decimals, lists and dynamic text** work in tasks and programs.
- **Devices:** 1024x768 screen or VGA text, COM1, PS/2 keyboard (US layout),
  PIT timer, and the primary IDE disk, holding 16 files of up to 4 KiB. The
  shell can save up to 200 bytes a line.

## Files

| File | Purpose |
|---|---|
| `kernel.agi` | Memory, tasks, programs, drivers, files, shell, screen font |
| `user/*.agi` | Programs built into the kernel |
| `build.sh`, `test.sh` | Build the kernel and ISO; boot and check it in QEMU |

## Writing your own kernel

The target `x86_64-kernel` supplies what a language cannot express: entering
64-bit mode, and saving and restoring the CPU around interrupts. Your program
defines the rest. The compiler names any of these that are missing:

```
fn kernel_main() -> void                  # called once, interrupts off
fn kernel_interrupt(frame: i64) -> i64    # returns the CPU state to resume
fn kernel_task_exit(code: i64) -> void    # a task's function returned
fn kernel_print(text: i64) -> void        # behind print
fn kernel_abort(code: i64) -> void        # fatal error, must not return
fn kernel_sleep(ms: i64) -> void          # behind sleep_ms
fn kernel_uptime_ms() -> i64              # behind monotonic_ns
```

The 384 KiB from `0x200000` are zeroed memory for the kernel's own tables. The
entry code writes the addresses listed at the top of `kernel.agi` into its first
words. The saved state at `frame` is 512 bytes of FPU and SSE state, the address
of the other registers, and the FS base; `task_prepare` shows how to build one.
Each task needs a page of runtime memory, whose address goes into its FS base
and into the page's last word.

Programs for the kernel use the target `x86_64-agi`.

## Hardware builtins

`hw_in8/16/32`, `hw_out8/16/32`, `hw_read8/16/32/64`, `hw_write8/16/32/64`,
`hw_irq_save`, `hw_irq_restore`, `hw_wait`, `hw_stop`, `hw_yield`,
`hw_read_cr2`, `hw_write_cr3`, `hw_invlpg`, `hw_fn_addr` and `hw_str_addr`. They
exist only for these two targets, so ordinary programs cannot use them. Memory
is read and written exactly as written in the source, as devices need.

Code reached from `kernel_interrupt` must not create text or lists, because it
interrupts tasks at any point. The compiler checks this.

## Boundaries

- One CPU core; no USB, network, sound, GPU, ACPI, SATA/NVMe or sub-second clock
  beyond 10 ms ticks. Machines without a PS/2 keyboard, legacy timer or legacy
  interrupt controller are not supported.
- No loading of programs from disk, no pipes, and programs cannot use files.
- Overwriting a file is not crash-safe.
- Secure Boot is not supported. Physical hardware is untested.
