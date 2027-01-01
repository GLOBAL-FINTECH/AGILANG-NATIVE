#!/usr/bin/env bash
# The same kernels in AGILANG (native and through C), C, C++, Rust, Go and
# plain Python, and the JSON round of bench/json: builds everything, runs
# each kernel RUNS times (default 5; Python PY_RUNS, default 1) and prints
# the median times as a Markdown table. Every language must print the same
# checksum for a kernel, or the script fails. Tools that are missing are
# skipped. Usage: bash bench/compare/run.sh [kernel...]
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
OUT="${OUT:-${TMPDIR:-/tmp}/agilang-compare}"
RUNS="${RUNS:-5}"
PY_RUNS="${PY_RUNS:-1}"
AGILANG="${AGILANG:-$ROOT/target/release/agilang}"
KERNELS=("$@")
[ ${#KERNELS[@]} -eq 0 ] && KERNELS=(sum sieve matmul fib bytes json)
mkdir -p "$OUT"
have() { command -v "$1" >/dev/null 2>&1; }

# name -> command line (a kernel is chosen with KERNEL=...)
declare -A CMD
ORDER=()
add() { CMD[$1]="$2"; ORDER+=("$1"); }
build() { echo "building $1" >&2; }

if [ -x "$AGILANG" ]; then
  build "AGILANG"
  (cd "$OUT" && "$AGILANG" build --backend native "$ROOT/bench/loops/loops.agi" -o "$OUT/agi_native" >/dev/null)
  (cd "$OUT" && "$AGILANG" build --backend native "$ROOT/bench/json/bench.agi" -o "$OUT/agi_json_native" >/dev/null)
  add "AGILANG native" "$OUT/agi_native"
  if (cd "$OUT" && "$AGILANG" build --backend c "$ROOT/bench/loops/loops.agi" -o "$OUT/agi_c" >/dev/null 2>&1 &&
      "$AGILANG" build --backend c "$ROOT/bench/json/bench.agi" -o "$OUT/agi_json_c" >/dev/null 2>&1); then
    add "AGILANG via C" "$OUT/agi_c"
  fi
fi
if have gcc; then build C; gcc -O2 -o "$OUT/c" "$HERE/kernels.c"; add "C (gcc -O2)" "$OUT/c"; fi
if have g++; then build C++; g++ -O2 -x c++ -o "$OUT/cpp" "$HERE/kernels.c"; add "C++ (g++ -O2)" "$OUT/cpp"; fi
if have rustc; then build Rust; rustc -O -o "$OUT/rust" "$HERE/kernels.rs" 2>/dev/null; add "Rust (rustc -O)" "$OUT/rust"; fi
if have go; then
  build Go
  (cd "$OUT" && go build -o "$OUT/go" "$HERE/kernels.go" && go build -o "$OUT/go_json" "$ROOT/bench/json/bench.go")
  add "Go" "$OUT/go"
fi
if have python3 && [ -z "${SKIP_PYTHON:-}" ]; then add "Python (plain)" "python3 $HERE/python.txt"; fi

# The JSON round has its own programs.
json_cmd() {
  case "$1" in
    "AGILANG native") echo "$OUT/agi_json_native" ;;
    "AGILANG via C") echo "$OUT/agi_json_c" ;;
    "Go") echo "$OUT/go_json" ;;
    "Python (plain)") echo "python3 $HERE/json.txt" ;;
    *) echo "" ;;
  esac
}

# One run: prints "checksum ms".
once() {
  local kernel=$1 who=$2 line
  if [ "$kernel" = json ]; then
    local cmd; cmd=$(json_cmd "$who"); [ -z "$cmd" ] && return 1
    line=$($cmd | tr '\n' ' ')
    # bench/json prints "bytes N sum S ms per round T"; json.txt "json S T ms".
    local sum ms
    sum=$(echo "$line" | grep -oE "(sum|json) [0-9]+" | grep -oE "[0-9]+")
    ms=$(echo "$line" | grep -oE "(round|[0-9]) [0-9]+( ms)?\s*$" | grep -oE "[0-9]+" | tail -1)
    echo "$sum $ms"
  else
    line=$(KERNEL=$kernel ${CMD[$who]} | grep "^$kernel ")
    echo "$line" | awk '{print $2, $3}'
  fi
}

median() { sort -n | awk '{a[NR]=$1} END {print a[int((NR+1)/2)]}'; }

declare -A RESULT
status=0
for kernel in "${KERNELS[@]}"; do
  want=""
  for who in "${ORDER[@]}"; do
    runs=$RUNS
    [[ "$who" == Python* ]] && runs=$PY_RUNS
    times=()
    sum=""
    for r in $(seq 1 "$runs"); do
      got=$(once "$kernel" "$who") || { sum=""; break; }
      sum=${got% *}
      times+=("${got#* }")
    done
    if [ -z "$sum" ]; then RESULT[$kernel,$who]="—"; continue; fi
    if [ -z "$want" ]; then want=$sum; fi
    if [ "$sum" != "$want" ]; then
      echo "checksum differs: $kernel $who $sum, expected $want" >&2
      status=1
    fi
    RESULT[$kernel,$who]=$(printf '%s\n' "${times[@]}" | median)
  done
done

echo
echo "Median ms ($RUNS runs; Python $PY_RUNS), $(nproc) cores, $(grep -m1 'model name' /proc/cpuinfo 2>/dev/null | cut -d: -f2 | sed 's/^ //'), $(date -u +%Y-%m-%d)"
echo
printf '| Kernel |'; for who in "${ORDER[@]}"; do printf ' %s |' "$who"; done; echo
printf '|---|'; for who in "${ORDER[@]}"; do printf '%s' '---:|'; done; echo
for kernel in "${KERNELS[@]}"; do
  printf '| %s |' "$kernel"
  for who in "${ORDER[@]}"; do printf ' %s |' "${RESULT[$kernel,$who]:-—}"; done
  echo
done
exit $status
