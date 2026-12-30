#!/usr/bin/env bash
# Boots the kernel in QEMU and drives the shell: over the serial port, and
# through the emulated PS/2 keyboard. Usage: test.sh [direct] [bios] [uefi]
set -euo pipefail
cd "$(dirname "$0")"
work=$(mktemp -d)
qemu=
trap '[[ -n $qemu ]] && kill "$qemu" 2>/dev/null; rm -rf "$work"' EXIT
name=

boot() { # boot NAME QEMU-ARGUMENTS...
    name=$1; shift
    log=build/boot-$name.log
    : >"$log"
    rm -f "$work"/*.in "$work"/*.out
    mkfifo "$work"/{serial,monitor}.{in,out}
    local media=(-boot d -cdrom build/agi-kernel.iso)
    [[ $name == direct* ]] && media=(-kernel build/kernel.elf)
    qemu-system-x86_64 -accel tcg -display none -nic none -no-reboot "${media[@]}" \
        -chardev "pipe,id=com,path=$work/serial" -serial chardev:com \
        -chardev "pipe,id=mon,path=$work/monitor" -mon chardev=mon \
        "$@" 2>"build/qemu-$name.log" &
    qemu=$!
    exec 7<>"$work/serial.in" 8<>"$work/monitor.in"
    cat "$work/serial.out" >"$log" &
    cat "$work/monitor.out" >/dev/null &
    seen=0
    echo "== $name"
}
fail() {
    echo "FAILED ($name): $1" >&2
    tr -d '\r' <"$log" | tail -n 60 >&2
    cat "build/qemu-$name.log" >&2
    exit 1
}
expect() { # expect TEXT [SECONDS]: wait for TEXT after everything matched so far
    local limit=$((SECONDS + ${2:-30})) at
    while :; do
        at=$(tail -c +$((seen + 1)) "$log" | grep -aobF -m1 -- "$1" | head -n1 | cut -d: -f1 || true)
        if [[ -n $at ]]; then seen=$((seen + at + ${#1})); echo "  ok: $1"; return; fi
        ((SECONDS < limit)) || fail "expected: $1"
        sleep 0.1
    done
}
send() { printf '%s\r' "$1" >&7; }
keys() { local k; for k in "$@"; do echo "sendkey $k" >&8; sleep 0.15; done; }
ready() { expect "self-test OK" "${1:-60}"; expect "agi> "; }
off() { kill "$qemu" 2>/dev/null || true; wait "$qemu" 2>/dev/null || true; qemu=; exec 7>&- 8>&-; }
free_pages() { # sets $free
    send mem; expect " KiB free"
    free=$(tr -d '\r' <"$log" | grep -ao '[0-9]* KiB free' | tail -n1)
}

features() { # Everything a user can do, on a fresh disk.
    ready
    send apps; expect intruder
    send "run hello"
    expect "Hello from an AGILANG program in user mode"
    expect "average 2.5833333333333335"
    expect "0.1 + 0.2 = 0.30000000000000004"
    expect "slept 50 ms"
    expect "ended with code 0"
    free_pages; before=$free
    # A stray program is stopped without harming the kernel.
    send "run intruder"
    expect "FAULT: page fault in intruder"
    expect "address 0x0000000000200000"
    expect "Program stopped"
    expect "ended with code 142"
    # The shell stays usable while programs that never yield compute.
    send "run compute &"; expect "started"
    send "run compute &"; expect "started"
    send tasks; expect "compute  ready"; expect "compute  ready"
    send uptime; expect " seconds" 5
    expect "compute: decimals stayed correct" 60
    expect "compute: decimals stayed correct" 60
    send "run compute &"; expect "pid "
    sleep 0.3
    pid=$(tr -d '\r' <"$log" | grep -a 'started, pid' | tail -n1 | tr -dc 0-9)
    send "kill $pid"; expect stopped
    send "kill 1"; expect "no running program"
    sleep 0.5
    free_pages; after=$free
    [[ $before == "$after" ]] || fail "programs leaked memory: $before, then $after"
    echo "  ok: memory returned ($after)"
    # Keyboard: shift, backspace and letters.
    keys shift-h e l p ret; expect Help; expect "unknown command"
    keys h e l x backspace p ret
    expect "write NAME TEXT"
    # Disk: nothing is written before an explicit format.
    send ls; expect "not formatted"
    send format; expect "destroys everything"
    send "format ERASE"; expect formatted
    send "write note.txt Kernel text 123"; expect saved
    send "write two second"; expect saved
    send "rm two"; expect deleted
    send "cat two"; expect "no such file"
    send ls; expect "note.txt  15 bytes"; expect "1 file(s)"
    send test; expect "self-test OK"
}
persistence() { ready; send "cat note.txt"; expect "Kernel text 123"; }
crash() { # crash KIND TEXT: the guard must catch it, with a report
    ready
    send "crash $1"; expect "FAULT: $2"; expect "AGI PANIC: fault in kernel code"
}
new_disk() { rm -f "$1"; truncate -s 4M "$1"; }

modes=("$@"); ((${#modes[@]})) || modes=(direct bios uefi)
for mode in "${modes[@]}"; do
    disk=build/disk-$mode.img
    new_disk "$disk"
    drive=(-drive "file=$disk,format=raw,if=ide,index=0")
    if [[ $mode == uefi ]]; then
        cp /usr/share/OVMF/OVMF_VARS_4M.fd "$work/vars.fd"
        firmware=(-m 256 -cpu max
            -drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd
            -drive "if=pflash,format=raw,file=$work/vars.fd")
        boot uefi "${firmware[@]}" "${drive[@]}"; features; off
        boot uefi-again "${firmware[@]}" "${drive[@]}"; persistence; off
    elif [[ $mode == direct ]]; then
        # No boot loader: QEMU places the compiler's output in memory itself.
        boot direct -m 32 "${drive[@]}"; features; off
    else
        boot bios -m 32 "${drive[@]}"; features; off
        boot bios-again -m 32 "${drive[@]}"; persistence
        send reboot; expect restarting
        for _ in $(seq 50); do kill -0 "$qemu" 2>/dev/null || break; sleep 0.1; done
        ! kill -0 "$qemu" 2>/dev/null || fail "reboot did not reset the machine"
        off
        # Newer CPU with SMEP and SMAP, 5 GiB of memory, no disk.
        boot bios-large -m 5G -cpu max
        ready; send disk; expect "disk size 0 KiB"; send ls; expect "no disk"
        send "run hello"; expect "ended with code 0"; off
        boot crash-null -m 32; crash null "page fault"; off
        boot crash-code -m 32; crash code "page fault"; off
        boot crash-stack -m 32; crash stack "double fault"; off
    fi
done
echo "All kernel boot tests passed"
