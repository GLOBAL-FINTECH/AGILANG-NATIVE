#!/usr/bin/env bash
# Builds build/kernel.elf and build/agi-kernel.iso (BIOS, and UEFI when GRUB's
# x86_64-efi modules are installed).
set -euo pipefail
cd "$(dirname "$0")"
root=$(cd .. && pwd)
cli=${AGILANG_BIN:-"$root/target/release/agilang"}
rm -rf build/iso build/user
mkdir -p build/iso/boot/grub build/user
# The bootstrap and FXSAVE context switch support baseline x86-64, without AVX.
common=(-m64 -march=x86-64 -mtune=generic -std=gnu11 -O2 -Wall -Wextra -Wno-unused-function -Wno-sign-compare
    -ffreestanding -fwrapv -fno-strict-aliasing -fno-stack-protector -fcf-protection=none
    -fno-delete-null-pointer-checks -fno-tree-loop-distribute-patterns
    -fno-math-errno -fno-asynchronous-unwind-tables -ffunction-sections -fdata-sections
    -U_FORTIFY_SOURCE -DAGI_FREESTANDING)
emit() { "$cli" build "$1" --emit-c -o "$2" >/dev/null; generated="$(dirname "$2")/generated/$(basename "$1" .agi).c"; }

# Programs. Position-independent code reaches its data at 512 GiB.
user=("${common[@]}" -fPIE -ftls-model=local-exec -DAGI_USER)
gcc "${user[@]}" -fno-builtin -c runtime.c -o build/user/runtime.o
gcc "${user[@]}" -c user/start.S -o build/user/start.o
for app in hello compute intruder diskdemo; do
    emit "user/$app.agi" "build/user/$app-host"
    gcc "${user[@]}" -c "$generated" -o "build/user/$app.o"
    ld -m elf_x86_64 -nostdlib --gc-sections --build-id=none -z noexecstack -z max-page-size=4096 \
        -T user/user.ld build/user/start.o "build/user/$app.o" build/user/runtime.o -o "build/user/$app.elf"
    test -z "$(nm -u "build/user/$app.elf")"
    objcopy -O binary "build/user/$app.elf" "build/user/$app.bin"
done
diskdir=$(mktemp -d build/pack.XXXXXXXX)
trap 'rm -rf -- "$diskdir"' EXIT
bash pack-disk.sh build/user/diskdemo.bin "$diskdir/demo.img"
mv -fT "$diskdir/demo.img" build/demo.img

kernel=("${common[@]}" -fno-pie -mno-red-zone -ftls-model=local-exec)
emit kernel.agi build/kernel-host
gcc "${kernel[@]}" -c "$generated" -o build/kernel.o
gcc "${kernel[@]}" -fno-builtin -c runtime.c -o build/runtime.o
gcc -m64 -c entry.S -o build/entry.o
gcc -m64 -c font.S -o build/font.o
ld -m elf_x86_64 -nostdlib --gc-sections --build-id=none -z noexecstack -z max-page-size=4096 \
    -T kernel.ld build/entry.o build/kernel.o build/runtime.o build/font.o -o build/kernel.elf
grub-file --is-x86-multiboot build/kernel.elf
test -z "$(nm -u build/kernel.elf)"
# Interrupt code must not open the interrupted task's allocation scopes.
if nm build/kernel.elf | grep -E ' agi_body_(kernel_interrupt|schedule|system_call|fault|panic|put|kernel_print)'; then
    echo "interrupt code uses scoped allocation" >&2
    exit 1
fi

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
