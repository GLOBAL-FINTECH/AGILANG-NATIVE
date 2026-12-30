#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
for ram in 32 128; do
    log="build/boot-$ram.log"
    status=0
    timeout 25s qemu-system-x86_64 -accel tcg -m "$ram" -display none \
        -monitor none -serial stdio -nic none -no-reboot -boot d \
        -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
        -cdrom build/agi-kernel.iso >"$log" 2>&1 || status=$?
    echo "QEMU ${ram} MiB, status $status"
    cat "$log"
    test "$status" -eq 33
    grep -Fq 'AGI Kernel Started' "$log"
    grep -Fq 'AGILANG page allocator OK' "$log"
    if grep -Fq 'AGI PANIC' "$log"; then exit 1; fi
done
