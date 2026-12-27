#!/usr/bin/env bash
# Device-free C-level regressions; no Rust toolchain or Windows hardware needed.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
tests=crates/agilang-codegen-c/tests/c_runtime
cc_bin="${CC:-cc}"
extra=()
if [[ "${AGILANG_C_SANITIZE:-0}" == 1 ]]; then
    extra=(-fsanitize=address,undefined -fno-omit-frame-pointer -g)
fi
"$cc_bin" -std=c11 -O2 "${extra[@]}" "$tests/posix.c" -pthread -lm -o "$tmp/posix"
"$tmp/posix"
"$cc_bin" -std=c11 -O2 "${extra[@]}" -I "$tests/mock" "$tests/winmm_mock.c" -o "$tmp/winmm"
"$tmp/winmm"
"$cc_bin" -std=c11 -O2 "${extra[@]}" "$tests/gpu_bridge.c" -lm -o "$tmp/gpu"
"$tmp/gpu"
"$cc_bin" -std=c11 -O2 "${extra[@]}" "$tests/gpu_tensor_bridge.c" -lm -o "$tmp/gpu_tensor"
"$tmp/gpu_tensor"
"$cc_bin" -std=c11 -O2 "${extra[@]}" "$tests/file_cache.c" -pthread -lm -o "$tmp/file_cache"
"$tmp/file_cache"
expect_failure() {
    local expected="$1"; shift
    local status=0
    "$@" >"$tmp/fail.log" 2>&1 || status=$?
    if [[ "$status" != "$expected" ]]; then
        cat "$tmp/fail.log"
        echo "Expected exit $expected; got $status: $*" >&2
        return 1
    fi
}
"$cc_bin" -std=c11 -O2 "${extra[@]}" "$tests/remainder.c" -o "$tmp/remainder"
"$tmp/remainder"
expect_failure 2 "$tmp/remainder" signed
expect_failure 2 "$tmp/remainder" unsigned
expect_failure 2 "$tmp/posix" read-oob
expect_failure 2 "$tmp/posix" nested-oob
expect_failure 1 "$tmp/gpu" shape
expect_failure 1 "$tmp/gpu" overflow
expect_failure 1 "$tmp/gpu" nonfinite
expect_failure 1 "$tmp/gpu" policy
echo "PASS: eight invalid-input exit-status cases"
