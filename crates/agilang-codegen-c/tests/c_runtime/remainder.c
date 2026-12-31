#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include "../../src/failing.h"
#include "../../src/integer_remainder.h"

int main(int argc, char **argv) {
    if (argc > 1) {
        if (argv[1][0] == 's') (void)agi_rem_i64(5, 0);
        else (void)agi_rem_u64(5, 0);
        return 99;
    }
    assert(INT64_C(65535) * 65537 == INT64_C(4294967295));
    assert(agi_rem_i64(INT64_MIN, -1) == 0);
    assert(agi_rem_i64(INT64_MIN, 3) == -2);
    assert(agi_rem_u64(UINT64_MAX, 256) == 255);
    for (int a = -100; a <= 100; ++a)
        for (int b = -17; b <= 17; ++b)
            if (b) assert(agi_rem_i64(a, b) == a - (a / b) * b);
    puts("PASS: integer width, signed and unsigned remainder, minimum integer");
    return 0;
}
