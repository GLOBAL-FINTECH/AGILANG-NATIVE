#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
root=$(cd ../.. && pwd)
cli=${AGILANG_BIN:-"$root/target/release/agilang"}
mkdir -p build/iso/boot/grub
"$cli" build kernel.agi --emit-c -o build/kernel
gcc -DAGILANG_KERNEL -m64 -O2 -ffreestanding -fno-stack-protector -fno-pie -mno-red-zone -mgeneral-regs-only \
    -fno-asynchronous-unwind-tables -ffunction-sections -fdata-sections \
    -c build/generated/kernel.c -o build/kernel.o
gcc -m64 -c entry.S -o build/entry.o
ld -m elf_x86_64 -nostdlib --gc-sections --build-id=none -z max-page-size=4096 \
    -T kernel.ld build/entry.o build/kernel.o -o build/kernel.elf
grub-file --is-x86-multiboot build/kernel.elf
test -z "$(nm -u build/kernel.elf)"
nm build/kernel.elf | grep -w kernel_main_agi
cp build/kernel.elf build/iso/boot/kernel.elf
cat >build/iso/boot/grub/grub.cfg <<'GRUB'
set timeout=0
set default=0
terminal_output console
menuentry "AGI Kernel" {
    multiboot /boot/kernel.elf
    boot
}
GRUB
grub-mkrescue -o build/agi-kernel.iso build/iso
