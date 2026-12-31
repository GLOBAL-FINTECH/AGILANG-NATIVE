#define _POSIX_C_SOURCE 200809L
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdbool.h>
#include <string.h>
#include <math.h>
#include <pthread.h>
#include <unistd.h>
#include <sys/wait.h>
typedef struct { double *data; size_t length, capacity; bool owns_data; } agi_list_f64;
#include "../../src/failing.h"
#include "../../src/list_scope.h"
#include "../../src/string_scope.h"
#define small char /* Windows RPC SDK macro */
#include "../../src/native_io.h"

static char path[] = "/tmp/agilang-cache-XXXXXX";
static char replacement[] = "/tmp/agilang-cache-new-XXXXXX";
static void write_byte_file(const char *p, unsigned char value) {
    double bytes[] = {value,0,128,63,0,0,0,64};
    assert(agi_io_file_write_bytes(p,(agi_list_f64){bytes,8,8,false}) == 0);
}
static void *replace_in_worker(void *unused) {
    (void)unused;
    assert(agi_io_file_cache_configure(4096) == 0);
    assert(agi_io_file_read_bytes(path).data[0] == 8);
    write_byte_file(path,12);
    agi_io_file_cache_clear();
    agi_num_leave(NULL,NULL);
    return NULL;
}
int main(void) {
    int fd=mkstemp(path), other=mkstemp(replacement);
    assert(fd >= 0 && other >= 0);
    close(fd); close(other);
    write_byte_file(path,0);
    assert(agi_io_file_cache_configure(-1) == -1);
    assert(agi_io_file_cache_configure(4096) == 0);
    agi_list_f64 result=agi_io_file_read_f32le(path,0,2);
    assert(result.length==2 && result.data[0]==1 && result.data[1]==2);
    result.data[0]=99;
    assert(agi_io_file_read_f32le(path,0,2).data[0]==1);
    assert(agi_io_file_cache_hits()==1);
    assert(agi_io_file_read_f32le(path,4,1).data[0]==2);
    assert(agi_io_file_read_bytes(path).data[2]==128);
    assert(agi_io_file_cache_hits()==2);
    assert(agi_io_file_read_bytes(path).data[2]==128);
    assert(agi_io_file_cache_hits()==3);
    assert(agi_io_file_cache_bytes()<=4096);
    agi_num_leave(NULL,NULL);
    assert(agi_io_file_read_f32le(path,0,2).data[0]==1);
    assert(agi_io_file_cache_hits()==4);
    write_byte_file(path,8);
    assert(agi_io_file_read_bytes(path).data[0]==8);
    pthread_t thread;
    assert(!pthread_create(&thread,NULL,replace_in_worker,NULL));
    assert(!pthread_join(thread,NULL));
    assert(agi_io_file_read_bytes(path).data[0]==12);
    write_byte_file(replacement,21);
    assert(agi_io_file_rename(replacement,path)==0);
    assert(agi_io_file_read_bytes(path).data[0]==21);
    agi_io_file_cache_clear();
    assert(agi_io_file_cache_bytes()==0);
    assert(agi_io_file_cache_configure(128)==0);
    /* One float range fits, two different ranges cannot fit simultaneously. */
    assert(agi_io_file_read_f32le(path,0,1).length==1);
    assert(agi_io_file_cache_bytes()>0 && agi_io_file_cache_bytes()<=128);
    assert(agi_io_file_read_f32le(path,4,1).data[0]==2);
    assert(agi_io_file_read_f32le(path,0,1).length==1);
    assert(agi_io_file_cache_hits()==0);
    assert(agi_io_file_cache_configure(1)==0);
    assert(agi_io_file_read_bytes(path).length==8);
    assert(agi_io_file_cache_bytes()==0);
    assert(agi_io_file_cache_configure(0)==0);
    assert(agi_io_file_read_bytes(path).length==8);
    assert(agi_io_file_read_bytes(path).length==8);
    assert(agi_io_file_cache_hits()==0);
    agi_num_leave(NULL,NULL);
    /* Successful writes warm byte reads; input mutation cannot alter them. */
    assert(agi_io_file_cache_configure(4096)==0);
    double batch[]={17,18,19};
    assert(!agi_io_file_write_bytes(path,(agi_list_f64){batch,3,3,false}));
    batch[0]=42;
    result=agi_io_file_read_bytes(path);
    assert(result.length==3 && result.data[0]==17 && result.data[2]==19);
    assert(agi_io_file_cache_hits()==1);
    assert(!agi_io_file_append_bytes(path,(agi_list_f64){batch,3,3,false}));
    result=agi_io_file_read_bytes(path);
    assert(result.length==6 && result.data[0]==17 && result.data[3]==42);
    assert(agi_io_file_cache_hits()==1);
    assert(agi_io_file_read_bytes(path).length==6);
    assert(agi_io_file_cache_hits()==2);
    /* Invalid bytes cannot truncate or partially append a batch. */
    for (int mode=0;mode<2;mode++) {
        pid_t child=fork();
        assert(child>=0);
        if (!child) {
            double invalid[]={10,256};
            if (mode) agi_io_file_append_bytes(path,(agi_list_f64){invalid,2,2,false});
            else agi_io_file_write_bytes(path,(agi_list_f64){invalid,2,2,false});
            _exit(99);
        }
        int status;
        assert(waitpid(child,&status,0)==child && WIFEXITED(status) && WEXITSTATUS(status)==2);
        agi_io_file_cache_clear();
        result=agi_io_file_read_bytes(path);
        assert(result.length==6 && result.data[5]==19);
    }
    double zero=-0.0;
    assert(!agi_io_file_write_bytes(path,(agi_list_f64){&zero,1,1,false}));
    assert(!signbit(agi_io_file_read_bytes(path).data[0]));
    assert(!agi_io_file_append_bytes(path,(agi_list_f64){0}));
    assert(agi_io_file_read_bytes(path).length==1);
    assert(!agi_io_file_write_bytes(path,(agi_list_f64){0}));
    assert(agi_io_file_read_bytes(path).length==0);
    assert(!agi_io_file_append_bytes(replacement,(agi_list_f64){batch,3,3,false}));
    assert(agi_io_file_read_bytes(replacement).data[0]==42);
    unlink(replacement);
    assert(agi_io_file_cache_configure(4096)==0);
    write_byte_file(path,0);
    assert(agi_io_file_read_f32le(path,0,2).data[1]==2);
    assert(agi_io_file_read_f32le(path,4,1).data[0]==2);
    assert(agi_io_file_cache_hits()==1);
    assert(agi_io_file_read_f32le(path,1,1).length==1);
    assert(agi_io_file_cache_hits()==1); /* unaligned offset must miss */
    agi_num_leave(NULL,NULL);
    /* Warm-cache benchmark. Every iteration releases its caller-owned copy. */
    FILE *f=fopen(path,"wb");
    assert(f);
    unsigned char bytes[4096]={0};
    for (int i=0;i<128;i++) assert(fwrite(bytes,1,sizeof bytes,f)==sizeof bytes);
    assert(!fclose(f));
    int64_t elapsed[2];
    for (int mode=0;mode<2;mode++) {
        assert(agi_io_file_cache_configure(mode ? 2*1024*1024 : 0)==0);
        assert(agi_io_file_read_f32le(path,0,131072).length==131072);
        agi_num_leave(NULL,NULL);
        int64_t start=agi_io_monotonic_ns();
        for (int i=0;i<200;i++) {
            assert(agi_io_file_read_f32le(path,0,131072).length==131072);
            agi_num_leave(NULL,NULL);
        }
        elapsed[mode]=agi_io_monotonic_ns()-start;
        assert(agi_io_file_cache_hits()==(mode ? 200 : 0));
    }
    printf("PASS: cached ranges, isolation, eviction, write/rename/worker invalidation; 200 reads uncached %.2f ms, cached %.2f ms\n",
        elapsed[0]/1e6,elapsed[1]/1e6);
    assert(agi_io_file_cache_configure(2*1024*1024)==0);
    assert(agi_io_file_read_f32le(path,0,131072).length==131072);
    agi_num_leave(NULL,NULL);
    int64_t start=agi_io_monotonic_ns();
    for (int i=0;i<200;i++) {
        assert(agi_io_file_read_f32le(path,4*i,4096).length==4096);
        agi_num_leave(NULL,NULL);
    }
    int64_t overlap=agi_io_monotonic_ns()-start;
    assert(agi_io_file_cache_hits()==200 && agi_file_cache_entries==1);
    assert(agi_io_file_cache_configure(0)==0);
    start=agi_io_monotonic_ns();
    for (int i=0;i<200;i++) {
        assert(agi_io_file_read_f32le(path,4*i,4096).length==4096);
        agi_num_leave(NULL,NULL);
    }
    printf("PASS: 200 overlapping windows uncached %.2f ms, cached %.2f ms\n",
           (agi_io_monotonic_ns()-start)/1e6,overlap/1e6);
    /* Compare cumulative whole-file rewrites with batched appends. */
    double *records=calloc(200*256,sizeof(double));
    assert(records);
    for (size_t i=0;i<200*256;i++) records[i]=(double)(i%251);
    int64_t entry[2];
    for (int mode=0;mode<2;mode++) {
        assert(!agi_io_file_write_bytes(path,(agi_list_f64){0}));
        start=agi_io_monotonic_ns();
        for (size_t i=0;i<200;i++) {
            agi_list_f64 payload=mode
                ? (agi_list_f64){records+i*256,256,256,false}
                : (agi_list_f64){records,(i+1)*256,(i+1)*256,false};
            assert(!(mode ? agi_io_file_append_bytes(path,payload)
                          : agi_io_file_write_bytes(path,payload)));
        }
        entry[mode]=agi_io_monotonic_ns()-start;
        result=agi_io_file_read_bytes(path);
        assert(result.length==200*256);
        assert(!memcmp(result.data,records,result.length*sizeof(double)));
        agi_num_leave(NULL,NULL);
    }
    assert(!agi_io_file_append_bytes(path,(agi_list_f64){records,200*256,200*256,false}));
    result=agi_io_file_read_bytes(path);
    assert(result.length==400*256);
    assert(!memcmp(result.data+200*256,records,200*256*sizeof(double)));
    agi_num_leave(NULL,NULL);
    free(records);
    printf("PASS: 200 batches, rewrite %.2f ms, append %.2f ms\n",
           entry[0]/1e6,entry[1]/1e6);
    agi_io_file_cache_clear();
    assert(!agi_file_cache_head && !agi_file_cache_used);
    unlink(path);
    return 0;
}
