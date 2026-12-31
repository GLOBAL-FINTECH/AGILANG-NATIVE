# Unified native integration

Pinned input heads: native-backend `8f10f2d443f572293f20dd6e463e7b740b7d6ad2`, agi-kernel `e078e1d25aeed67ced16bab72bfae56cb7e6f67d`, ANA `69a5dc5069fe0ef71f8e00ec717ecc761778af87`.

The first merge integrates the ANA standard modules with the generic compiler.
The final integration uses the previously reconciled PR #35 tree (5029e75984426906949257494fb15e43a53a3105) as a
base, replaying the compiler and ANA delta after native-backend 23f878d77a.
The merge preserves the PR #35 kernel boot, arena, disk loader and branding
work and the native-first/C fallback toolchain. Both kernel paths implement the
new no-newline system call 5 alongside the existing line-writing syscall.
The native runtime's generic feature tests, ANA probes and earlier PR #35
regressions remain in CI. Hosted CI uses forced C and supported native
backends; macOS native execution is not claimed. Full acceptance requires
all CI jobs and separate AMI Nano training verification; GPU is not covered.
