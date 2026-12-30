# AGI Kernel 0.3

A small x86-64 kernel written in AGILANG. It boots from GRUB on BIOS and UEFI,
protects its memory, runs isolated programs and has a shell. It is tested in
QEMU only.

## Build and run

From the repository root on Ubuntu with Rust, GCC and binutils:

```sh
sudo apt-get install grub-pc-bin grub-efi-amd64-bin grub-common xorriso mtools qemu-system-x86 seabios ovmf
cargo build --release -p agilang-native-cli -p agilang-runtime-abi
bash kernel/build.sh
bash kernel/test.sh          # or: test.sh bios, test.sh uefi
# Optional framebuffer pixel checks require Node.js.
AGI_CHECK_LOGO=1 bash kernel/test.sh
```

Try it with a window, a keyboard and a 4 MiB disk:

```sh
qemu-system-x86_64 -m 64 -nic none -serial stdio -boot d \
    -drive file=kernel/build/demo.img,format=raw,if=ide,snapshot=on -cdrom kernel/build/agi-kernel.iso
```

Type `about` or `help`. The graphical console shows the AGILANG logo in
the top left. VGA text and serial consoles show the language name.
Use disposable QEMU images only. The command `format ERASE` overwrites
filesystem metadata on the first IDE disk. Snapshot mode discards changes on exit.

## Load a disk program

Type `rundisk` to run the separately compiled `user/diskdemo.agi` in user
mode. It prints a message and exits with code 23. No format is required.
The kernel does not contain this executable. To package a different trusted
AGIAPP1 binary, use `bash kernel/pack-disk.sh APP.bin NEW.img` and attach
that image instead. The packer refuses to overwrite an existing destination.

The slot is independent of AGIFS. Sector 256 contains the eight ASCII bytes
`AGIDISK1` and a little-endian 32-bit length. Sectors 257–384 hold up to
64 KiB. The loader checks the disk bounds, magic, entry point and memory
layout before starting the program. Images are unsigned. Use trusted code only.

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
| `kernel.agi` | Memory, tasks, programs, drivers, files, shell |
| `entry.S` | CPU start, interrupt entry and exit, tables |
| `runtime.c` | The few C library functions compiled AGILANG calls |
| `font.S` | Screen font |
| `user/*.agi` | Built-in programs and the disk-only demo |

To add a program, create `user/NAME.agi`, then add it to the loop in `build.sh`
and to `app_table` in `entry.S`.

## Hardware builtins

`hw_in8/16/32`, `hw_out8/16/32`, `hw_read8/16/32/64`, `hw_write8/16/32/64`,
`hw_irq_save`, `hw_irq_restore`, `hw_wait`, `hw_stop`, `hw_yield`,
`hw_read_cr2`, `hw_write_cr3`, `hw_invlpg`, `hw_fn_addr` and `hw_str_addr`.
They work only when the generated C is compiled with `-DAGI_FREESTANDING` for
x86-64. In an ordinary program they stop with an error.

Code reached from `kernel_interrupt` must not create text or lists, because the
allocation scope belongs to the interrupted task. `build.sh` checks the main
handlers for this.

## Boundaries

- One CPU core; no USB, network, sound, GPU, ACPI, SATA/NVMe or sub-second clock
  beyond 10 ms ticks. Machines without a PS/2 keyboard, legacy timer or legacy
  interrupt controller are not supported.
- One disk program slot. No pipes or direct filesystem calls from user mode.
- Overwriting a file is not crash-safe.
- Math functions beyond `sqrt`, `abs`, `floor` and `ceil` do not link yet.
- Secure Boot is not supported. Physical hardware is untested.

## Bounded-page regression target

The [arena kernel](arena/README.md) preserves the earlier PagePtr and PageMap
tests in a separate image. It has its own entry point, linker script and build
directory. Run it from the repository root after building the compiler.

```sh
(cd kernel/arena && ../../target/release/agilang run kernel.agi)
bash kernel/arena/build.sh
bash kernel/arena/test.sh
```

CI checks both images. Only use disposable virtual drives for the shell kernel.
