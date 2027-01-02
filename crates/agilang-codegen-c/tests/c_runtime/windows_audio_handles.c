/* Explicit hardware test only. Compile from an MSVC developer prompt.
 * Opens the default microphone; samples are discarded. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdbool.h>
#include <math.h>
typedef struct { double *data; size_t length,capacity; bool owns_data; } agi_list_f64;
#include "../../src/failing.h"
#include "../../src/list_scope.h"
#include "../../src/string_scope.h"
#include "../../src/native_io.h"
#include "../../src/handle_ids.h"
#include "../../src/audio_.h"

static int capture_cycle(void) {
    double samples[320] = {0};
    agi_list_f64 dst = {samples,320,320,false};
    int64_t mic = agi_io_audio_open_input(16000,1,320);
    if (mic < 1) return 1;
    int64_t n = agi_io_audio_wait_frames(mic,dst,2000);
    int64_t closed = agi_io_audio_close(mic);
    SecureZeroMemory(samples,sizeof samples);
    return n <= 0 || closed != 0;
}

int main(void) {
    DWORD baseline, after;
    for (int i=0;i<3;i++) if (capture_cycle()) return 1;
    Sleep(200);
    if (!GetProcessHandleCount(GetCurrentProcess(),&baseline)) return 2;
    for (int i=0;i<50;i++) if (capture_cycle()) return 3;
    Sleep(200);
    if (!GetProcessHandleCount(GetCurrentProcess(),&after)) return 4;
    printf("Process handles after warmup: %lu; after 50 cycles: %lu\n",
           (unsigned long)baseline,(unsigned long)after);
    /* Driver/OS housekeeping can change unrelated process handle counts;
     * a small tolerance still rejects one leaked handle per cycle. */
    return after > baseline && after - baseline > 2 ? 5 : 0;
}
