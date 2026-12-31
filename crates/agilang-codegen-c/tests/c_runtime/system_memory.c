/* sys_memory: every field is a plausible size, the peak covers the current
 * resident size, touching 64 MiB raises resident and private memory, and
 * unknown fields return -1 (driven by scripts/test-native-runtime-c.sh). */
#define _GNU_SOURCE
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdbool.h>
#include <string.h>
#include <math.h>
typedef struct { double *data; size_t length, capacity; bool owns_data; } agi_list_f64;
#include "../../src/failing.h"
#include "../../src/list_scope.h"
#include "../../src/string_scope.h"
#define small char /* Windows RPC SDK macro */
#include "../../src/native_io.h"
#include "../../src/system_memory.h"

int main(void) {
    int64_t total = agi_io_sys_memory(0), avail = agi_io_sys_memory(1);
    int64_t rss = agi_io_sys_memory(2), peak = agi_io_sys_memory(3), priv = agi_io_sys_memory(4);
    assert(total >= 64LL << 20);
    assert(avail > 0 && avail <= total);
    assert(rss > 0 && rss <= total);
    assert(peak >= rss);
    assert(priv > 0);
    size_t n = (size_t)64 << 20;
    unsigned char *block = malloc(n);
    assert(block);
    for (size_t i = 0; i < n; i += 4096) block[i] = (unsigned char)i;
    int64_t rss2 = agi_io_sys_memory(2), priv2 = agi_io_sys_memory(4);
    assert(rss2 >= rss + (48LL << 20));
    assert(priv2 >= priv + (48LL << 20));
    assert(agi_io_sys_memory(3) >= rss2);
    volatile unsigned char keep = block[4096];
    (void)keep;
    free(block);
    assert(agi_io_sys_memory(-1) == -1);
    assert(agi_io_sys_memory(5) == -1);
    puts("PASS: sys_memory fields, growth after touching 64 MiB, unknown fields");
    return 0;
}
