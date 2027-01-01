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
# live name limit_mb variable value: the most memory the program ever had in
# use at once, from the allocator's own count (AGILANG_MEMPROFILE): the same
# on every machine, unlike resident memory, which includes what the system
# and runtime take anyway.
live() {
  local name=$1 limit=$2 var=$3 value=$4 bytes
  bytes=$(env AGILANG_MEMPROFILE=1 "$var=$value" "$out/$name" 2>&1 | grep -o "at most [0-9]* bytes live" | grep -o "[0-9]*")
  echo "$name: at most ${bytes:-?} bytes in use (limit ${limit} MB)"
  if [ "${LIMITS:-0}" = 1 ] && { [ -z "$bytes" ] || [ "$bytes" -ge $((limit * 1048576)) ]; }; then
    echo "FAIL $name: ${bytes:-?} bytes in use at once, not under ${limit} MB"
    fail=1
  fi
}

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

CYCLES=${CYCLES:-1000000}
TIMES=${TIMES:-1000000}
STRUCTS=${STRUCTS:-10000000}
run inserts 50 env AGI_ROWS="${ROWS:-150000}" AGI_COUNT=0
run statements 16 env AGI_CYCLES="$CYCLES"
run errors 16 env AGI_TIMES="$TIMES"
run structs 16 env AGI_TIMES="$STRUCTS"
run json 50 env AGI_MB="${JSON_MB:-1024}"
# Prepared statements, exceptions and structs must not grow: under 1 MB
# in use at any time.
live statements 1 AGI_CYCLES "$CYCLES"
live errors 1 AGI_TIMES "$TIMES"
live structs 1 AGI_TIMES "$STRUCTS"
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
