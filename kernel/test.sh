#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
for ram in 32 128 1024; do
    log="build/boot-$ram.log"
    status=0
    timeout 25s qemu-system-x86_64 -accel tcg -d int,cpu_reset -D "build/trace-$ram.log" -m "$ram" -display none \
        -monitor none -serial stdio -nic none -no-reboot -boot d \
        -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
        -cdrom build/agi-kernel.iso >"$log" 2>&1 || status=$?
    echo "QEMU ${ram} MiB, status $status"
    cat "$log"
    if [[ "$status" -ne 33 ]]; then
        tail -n 80 "build/trace-$ram.log"
        objdump -d build/kernel.elf | tail -n 180
        exit 1
    fi
    grep -Fq 'AGI Kernel Started' "$log"
    grep -Fq 'x86-64 | Multiboot memory bounds OK' "$log"
    grep -Fq 'AGILANG page allocator OK | 63 pages free' "$log"
    grep -Fq 'AGILANG volatile page access OK' "$log"
    if grep -Fq 'AGI PANIC' "$log"; then exit 1; fi
done
