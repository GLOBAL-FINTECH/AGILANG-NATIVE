#!/usr/bin/env bash
# Builds build/kernel.elf with nothing but the AGILANG compiler. If GRUB's
# tools are installed, also packs it into build/agi-kernel.iso for BIOS and,
# with the x86_64-efi modules, UEFI.
set -euo pipefail
cd "$(dirname "$0")"
root=$(cd ../.. && pwd)
cli=${AGILANG_BIN:-"$root/target/release/agilang"}
rm -rf build/iso
mkdir -p build
"$cli" build kernel.agi --target x86_64-kernel -o build/kernel.elf \
    --with user/hello.agi --with user/compute.agi --with user/intruder.agi

if ! command -v grub-mkrescue >/dev/null; then
    rm -f build/agi-kernel.iso
    echo "GRUB not found: no ISO made"
    exit 0
fi
mkdir -p build/iso/boot/grub
grub-file --is-x86-multiboot build/kernel.elf
cp build/kernel.elf build/iso/boot/kernel.elf
cat >build/iso/boot/grub/grub.cfg <<'GRUB'
set timeout=0
set default=0
insmod all_video
set gfxmode=1024x768x32,auto
terminal_output console
menuentry "AGI Kernel" {
    multiboot /boot/kernel.elf
    boot
}
GRUB
grub-mkrescue -o build/agi-kernel.iso build/iso
