#!/usr/bin/env bash
# The unsafe allocator boundary (AGMEM-016H-05): mem_alloc, mem_resize and
# mem_free are raw memory, outside the compiler's ownership checks. Each
# program in boundary/ misuses them once; every check level that claims to
# find that misuse must stop the program with its message, and the clean*.agi
# programs must pass at every level. A fault exits with 70. Native backend; level 3
# needs Linux.
set -u
here=$(cd "$(dirname "$0")" && pwd)
agilang=${AGILANG:-$here/../../target/release/agilang}
out=${OUT:-$(mktemp -d)}
levels=${LEVELS:-"1 2 3"}
fail=0
# program: level=expected message (a level not listed: no claim).
expect() {
  case "$1:$2" in
    double_free:1|double_free:2) echo "released twice" ;;
    double_free:3) echo "memory fault" ;;
    after_free:1|after_free:2|after_free_first:1|after_free_first:2) echo "written after it was released" ;;
    after_free:3|after_free_first:3) echo "memory fault" ;;
    past_end:2|past_end:3) echo "past the end" ;;
    before_start:*|interior:*) echo "not given out" ;;
    *) echo "" ;;
  esac
}
for f in "$here"/boundary/*.agi; do
  name=$(basename "$f" .agi)
  "$agilang" build --backend native "$f" -o "$out/$name" >/dev/null 2>&1 || { echo "FAIL $name: does not build"; fail=1; continue; }
  for level in $levels; do
    # (The shell's own "Segmentation fault" notice is not wanted.)
    { AGILANG_MEMCHECK=$level "$out/$name" >"$out/$name.$level" 2>&1; code=$?; } 2>/dev/null
    want=$(expect "$name" "$level")
    if [ "${name#clean}" != "$name" ]; then
      if [ $code -ne 0 ] || grep -q AGILANG_MEMCHECK "$out/$name.$level"; then
        echo "FAIL clean at level $level"; fail=1
      fi
    elif [ -n "$want" ]; then
      if [ $code -ne 70 ] || ! grep -q "$want" "$out/$name.$level"; then
        echo "FAIL $name at level $level: expected \"$want\" (exit $code)"; fail=1
      fi
    fi
  done
done
[ $fail -eq 0 ] && echo "PASS allocator boundary"
exit $fail
