#!/usr/bin/env bash
# Device-free C-level regressions; no Rust toolchain or Windows hardware needed.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
tests=crates/agilang-codegen-c/tests/c_runtime
cc_bin="${CC:-cc}"
extra=(-std=c11 -O2)
if [[ "${AGILANG_C_SANITIZE:-0}" == 1 ]]; then
    extra+=(-fsanitize=address,undefined -fno-omit-frame-pointer -g)
fi
"$cc_bin" "${extra[@]}" "$tests/posix.c" -pthread -lm -o "$tmp/posix"
"$tmp/posix"
"$cc_bin" "${extra[@]}" -I "$tests/mock" "$tests/winmm_mock.c" -o "$tmp/winmm"
"$tmp/winmm"
"$cc_bin" "${extra[@]}" "$tests/gpu_bridge.c" -lm -o "$tmp/gpu"
"$tmp/gpu"
"$cc_bin" "${extra[@]}" "$tests/gpu_tensor_bridge.c" -lm -o "$tmp/gpu_tensor"
"$tmp/gpu_tensor"
"$cc_bin" "${extra[@]}" "$tests/packed_inference.c" -lm -o "$tmp/packed_inference"
"$tmp/packed_inference"
"$cc_bin" "${extra[@]}" "$tests/file_cache.c" -pthread -lm -o "$tmp/file_cache"
"$cc_bin" "${extra[@]}" "$tests/ranged_io.c" -pthread -lm -o "$tmp/ranged_io"
"$cc_bin" "${extra[@]}" "$tests/net_io.c" -pthread -lm -o "$tmp/net_io"
"$tmp/net_io"
"$tmp/ranged_io"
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
"$cc_bin" "${extra[@]}" "$tests/remainder.c" -o "$tmp/remainder"
"$tmp/remainder"
expect_failure 2 "$tmp/remainder" signed
expect_failure 2 "$tmp/remainder" unsigned
expect_failure 2 "$tmp/posix" read-oob
expect_failure 2 "$tmp/posix" nested-oob
expect_failure 1 "$tmp/gpu" shape
expect_failure 1 "$tmp/gpu" overflow
expect_failure 1 "$tmp/gpu" nonfinite
expect_failure 1 "$tmp/gpu" policy
expect_failure 2 "$tmp/ranged_io" past-end
expect_failure 2 "$tmp/ranged_io" negative-offset
expect_failure 2 "$tmp/ranged_io" negative-length
expect_failure 2 "$tmp/net_io" bad-port
expect_failure 2 "$tmp/net_io" bad-size
expect_failure 2 "$tmp/net_io" bad-timeout
echo "PASS: fourteen invalid-input exit-status cases"
