#define _POSIX_C_SOURCE 200809L
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdbool.h>
#include <math.h>
#include <pthread.h>

typedef struct { double *data; size_t length, capacity; bool owns_data; } agi_list_f64;
typedef struct { agi_list_f64 *data; size_t length, capacity; bool owns_data; } agi_list_list_f64;
#include "../../src/failing.h"
#include "../../src/list_scope.h"
#include "../../src/nested_scope.h"
#include "../../src/numeric_lists.h"
#include "../../src/string_scope.h"
#include "../../src/numeric_strings.h"
#include "../../src/native_io.h"
#include "../../src/handle_ids.h"
#include "../../src/audio_.h"
#include "../../src/tensor_.h"
#include "../../src/task_.h"

static void *convert(void *argument) {
    int64_t x = *(int64_t *)argument;
    for (int i=0; i<1000; i++) {
        agi_str_block *mark = agi_str_top;
        const char *first = agi_to_string_i64(x);
        const char *second = agi_to_string_i64(x+1);
        assert(strtoll(first,NULL,10) == x && strtoll(second,NULL,10) == x+1);
        agi_str_leave(mark,NULL);
        assert(agi_str_top == mark);
    }
    return NULL;
}
static agi_list_list_f64 returned_grid(void) {
    agi_list_f64 rows[2] = {agi_list_from_array_f64((double[]){1,2},2),
                            agi_list_from_array_f64((double[]){3,4},2)};
    return agi_list_from_array_list_f64(rows,2);
}
static int64_t owned_tensor_worker(int64_t channel) {
    agi_list_f64 data=agi_list_from_array_f64((double[]){1,2},2);
    int64_t foreign=agi_io_atomic_load(channel);
    int64_t local=agi_io_tensor_pack(data,8);
    assert(local>0 && local!=foreign);
    assert(!agi_io_tensor_release(foreign));
    (void)agi_to_string_i64(local);
    /* Intentionally leave the tensor and allocations for worker-exit cleanup. */
    return local;
}
int main(int argc, char **argv) {
    if (argc > 1) {
        agi_list_f64 xs=agi_list_from_array_f64((double[]){1},1);
        if (!strcmp(argv[1],"read-oob")) (void)agi_list_get_f64(xs,-1);
        if (!strcmp(argv[1],"nested-oob")) (void)agi_list_get_list_f64(returned_grid(),2);
        return 99;
    }
    const char *i = agi_to_string_i64(INT64_MIN), *j = agi_to_string_i64(INT64_MAX);
    const char *u = agi_to_string_u64(UINT64_MAX), *v = agi_to_string_u64(0);
    const char *x = agi_to_string_f64(1.25), *y = agi_to_string_f64(2.5);
    assert(!strcmp(i,"-9223372036854775808") && !strcmp(j,"9223372036854775807"));
    assert(!strcmp(u,"18446744073709551615") && !strcmp(v,"0"));
    assert(!strcmp(x,"1.25") && !strcmp(y,"2.5"));
    assert(!strcmp(agi_to_string_bool(true),"true") && !strcmp(agi_to_string_bool(false),"false"));
    agi_str_leave(NULL,NULL);
    for (int iteration=0; iteration<100000; iteration++) {
        agi_str_block *outer = agi_str_top;
        const char *borrowed = agi_to_string_i64(99);
        agi_str_block *inner = agi_str_top;
        const char *escaped = agi_to_string_i64(17);
        const char *temporary = agi_to_string_f64(8.5);
        assert(!strcmp(temporary,"8.5"));
        agi_str_leave(inner,escaped);
        assert(!strcmp(escaped,"17") && !strcmp(borrowed,"99"));
        agi_str_leave(outer,NULL);
        assert(agi_str_top == outer);
    }
    int64_t a=123, b=456;
    pthread_t t1,t2;
    assert(!pthread_create(&t1,NULL,convert,&a));
    assert(!pthread_create(&t2,NULL,convert,&b));
    assert(!pthread_join(t1,NULL) && !pthread_join(t2,NULL));
    assert(agi_io_sleep_ms_checked(-1) == -1 && agi_io_sleep_ms_checked(0xffffffffLL) == -1);
    int64_t t = agi_io_monotonic_ns();
    assert(agi_io_sleep_ms_checked(20) == 0 && agi_io_monotonic_ns()-t >= 10000000);
    double buffer[1] = {0};
    agi_list_f64 dst = {buffer,1,1,false};
    assert(agi_io_audio_read_frames(-1,dst) == -1);
    assert(agi_io_audio_read_nonblocking(-1,dst) == -1);
    assert(agi_io_audio_wait_frames(-1,dst,20) == -1);
    for (int iteration=0;iteration<10000;iteration++) {
        agi_num_block *mark=agi_num_top;
        agi_nested_block *nested_mark=agi_nested_top;
        agi_list_list_f64 grid=returned_grid();
        assert(agi_list_get_f64(agi_list_get_list_f64(grid,1),0)==3);
        assert(agi_list_set_f64(agi_list_get_list_f64(grid,1),1,7));
        assert(agi_list_get_f64(agi_list_get_list_f64(grid,1),1)==7);
        assert(!agi_list_set_f64(agi_list_get_list_f64(grid,1),2,13));
        agi_list_f64 returned=agi_list_clone_value_f64(agi_list_get_list_f64(grid,1));
        agi_nested_leave(nested_mark);
        agi_num_leave(mark,returned.data);
        assert(returned.data[1]==7);
        agi_num_leave(mark,NULL);
        assert(agi_num_top==mark && agi_nested_top==nested_mark);
    }
    agi_list_f64 input=agi_list_from_array_f64((double[]){1,2},2);
    agi_list_f64 bad={input.data,SIZE_MAX,SIZE_MAX,false};
    assert(agi_io_tensor_pack(bad,32)==-1);
    int64_t owner=agi_io_tensor_pack(input,8);
    int64_t channel=agi_io_chan_new(1,1);
    assert(owner>0 && channel>0 && owner!=channel);
    assert(agi_io_atomic_store(channel,owner)==owner);
    for (int i=0;i<64;i++) {
        int64_t task=agi_io_task_spawn(owned_tensor_worker,channel);
        assert(task>0 && task!=channel && task!=owner);
        int64_t foreign=agi_io_task_join(task);
        assert(foreign>0 && foreign!=owner && foreign!=task);
        assert(!agi_io_tensor_release(foreign));
    }
    assert(agi_io_tensor_release(owner));
    assert(agi_io_chan_close(channel));
    agi_num_leave(NULL,NULL);
    puts("PASS: scoped text and arrays, 100000 string scopes, 10000 nested scopes, thread ownership, sleep and audio stubs");
    return 0;
}
