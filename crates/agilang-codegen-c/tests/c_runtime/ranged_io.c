/* list_new, file_size and file_read_bytes_at: exact lengths and values, the
 * byte window, missing files, and the invalid-range and negative-length exits
 * (driven by scripts/test-native-runtime-c.sh). */
#define _POSIX_C_SOURCE 200809L
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdbool.h>
#include <string.h>
#include <math.h>
#include <unistd.h>
typedef struct { double *data; size_t length, capacity; bool owns_data; } agi_list_f64;
#include "../../src/failing.h"
#include "../../src/list_scope.h"
#include "../../src/string_scope.h"
#define small char /* Windows RPC SDK macro */
#include "../../src/native_io.h"

static char path[] = "/tmp/agilang-ranged-XXXXXX";

int main(int argc, char **argv) {
    int fd = mkstemp(path);
    assert(fd >= 0);
    close(fd);
    double bytes[10000];
    for (int i = 0; i < 10000; ++i) bytes[i] = (double)((i * 7) % 256);
    assert(agi_io_file_write_bytes(path, (agi_list_f64){bytes, 10000, 10000, false}) == 0);
    if (argc > 1 && strcmp(argv[1], "past-end") == 0) { agi_io_file_read_bytes_at(path, 9990, 11); return 0; }
    if (argc > 1 && strcmp(argv[1], "negative-offset") == 0) { agi_io_file_read_bytes_at(path, -1, 1); return 0; }
    if (argc > 1 && strcmp(argv[1], "negative-length") == 0) { agi_io_list_new(-1, 0.0); return 0; }

    agi_list_f64 z = agi_io_list_new(5000, 0.25);
    assert(z.length == 5000 && z.capacity == 5000 && z.owns_data);
    for (size_t i = 0; i < z.length; ++i) assert(z.data[i] == 0.25);
    agi_list_f64 empty = agi_io_list_new(0, 1.0);
    assert(empty.length == 0);

    assert(agi_io_file_size(path) == 10000);
    assert(agi_io_file_size("/tmp/agilang-ranged-does-not-exist") == -1);
    agi_list_f64 w = agi_io_file_read_bytes_at(path, 4093, 4100); /* crosses the 4 KiB buffer */
    assert(w.length == 4100 && w.capacity == 4100);
    for (size_t i = 0; i < w.length; ++i) assert(w.data[i] == (double)(((4093 + (int)i) * 7) % 256));
    agi_list_f64 tail = agi_io_file_read_bytes_at(path, 9990, 10);
    assert(tail.length == 10 && tail.data[9] == (double)((9999 * 7) % 256));
    agi_list_f64 none = agi_io_file_read_bytes_at(path, 10000, 0);
    assert(none.length == 0);
    agi_list_f64 whole = agi_io_file_read_bytes(path);
    assert(whole.length == 10000 && whole.data[1234] == bytes[1234]);
    agi_num_leave(NULL, NULL);
    remove(path);
    puts("PASS: ranged_io");
    return 0;
}
