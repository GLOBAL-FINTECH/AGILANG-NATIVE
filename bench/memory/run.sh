#!/usr/bin/env bash
# Memory stress tests (AGMEM). Builds each program with the native backend,
# runs it, and reports its time and peak resident memory (Linux: VmHWM from
# /proc). LIMITS=1 fails when a peak is over its limit. Sizes can be made
# smaller for CI: ROWS, CYCLES, TIMES, STRUCTS, JSON_MB.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cli="${AGILANG:-$here/../../target/release/agilang}"
out="${TMPDIR:-/tmp}/agi_memory"
mkdir -p "$out"
fail=0

# peak_mb command...: runs it, prints its last line and its peak in MB.
run() {
  local name=$1 limit=$2
  shift 2
  "$cli" build --backend native "$here/$name.agi" -o "$out/$name" > /dev/null
  "$@" "$out/$name" > "$out/$name.out" 2>&1 &
  local pid=$! peak=0 now
  while kill -0 "$pid" 2> /dev/null; do
    now=$(awk '/VmHWM/ {print $2}' "/proc/$pid/status" 2> /dev/null || echo 0)
    [ -n "$now" ] && [ "$now" -gt "$peak" ] && peak=$now
    sleep 0.05
  done
  local code=0
  wait "$pid" || code=$?
  local mb=$((peak / 1024))
  echo "$(tail -1 "$out/$name.out") | peak ${mb} MB (limit ${limit} MB) exit $code"
  if [ "$code" != 0 ]; then fail=1; fi
  if [ "${LIMITS:-0}" = 1 ] && [ "$mb" -gt "$limit" ]; then
    echo "FAIL $name: peak ${mb} MB is over ${limit} MB"
    fail=1
  fi
}

run inserts 80 env AGI_ROWS="${ROWS:-150000}" AGI_COUNT=0
run statements 16 env AGI_CYCLES="${CYCLES:-1000000}"
run errors 16 env AGI_TIMES="${TIMES:-1000000}"
run structs 16 env AGI_TIMES="${STRUCTS:-10000000}"
run json 96 env AGI_MB="${JSON_MB:-1024}"
# The same programs with released memory poisoned and never reused: a
# program that reads memory after it was released fails or gives other
# answers.
if [ "${MEMCHECK:-1}" = 1 ]; then
  for name in inserts statements errors; do
    AGI_ROWS=20000 AGI_CYCLES=20000 AGI_TIMES=20000 AGILANG_MEMCHECK=1 "$out/$name" > "$out/$name.check" 2>&1 || {
      echo "FAIL $name with AGILANG_MEMCHECK=1"
      cat "$out/$name.check"
      fail=1
    }
  done
fi
exit $fail
