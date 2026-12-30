#!/usr/bin/env bash
# Regenerate checked-in icons from the original, using ImageMagick 6 or 7.
set -euo pipefail
cd "$(dirname "$0")/../.."
im=convert
if command -v magick >/dev/null; then im=magick; fi
src=assets/branding/agilang-logo.png
"$im" "$src" -resize 128x128 -strip PNG32:editors/vscode/icons/agilang.png
"$im" "$src" -resize 64x64 -background '#101418' -alpha remove -alpha off -depth 8 BGRA:kernel/logo.bgra
"$im" "$src" -strip -define icon:auto-resize=256,128,64,48,32,16 assets/branding/agilang.ico
for size in 32 180 192 512; do
    "$im" "$src" -resize "${size}x${size}" -strip "PNG32:assets/branding/agilang-$size.png"
done
