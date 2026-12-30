#!/usr/bin/env bash
# Build a new, disposable 4 MiB IDE image. Never open the destination for writing.
set -euo pipefail
[[ $# == 2 && -f $1 ]] || { echo 'usage: pack-disk.sh APP.bin NEW.img' >&2; exit 2; }
tmp=$(mktemp -- "$(dirname -- "$2")/.agi-disk.XXXXXXXX")
trap 'rm -f -- "$tmp"' EXIT
size=$(stat -c %s -- "$1")
(( size >= 48 && size <= 65536 )) || { echo 'invalid image size' >&2; exit 1; }
printf 'AGIAPP1\0' | cmp -n 8 - "$1"
truncate -s 4M "$tmp"
# AGIDISK1 followed by a little-endian u32 byte count at sector 256.
{
    printf 'AGIDISK1'
    for shift in 0 8 16 24; do
        printf '%b' "$(printf '\\%03o' "$((size >> shift & 255))")"
    done
} | dd of="$tmp" bs=512 seek=256 conv=notrunc status=none
dd if="$1" of="$tmp" bs=512 seek=257 count=128 conv=notrunc status=none
ln -T -- "$tmp" "$2"
