/* ABI double for the bridge only; this test is not GPU execution. */
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdbool.h>
#include <math.h>
typedef struct { double *data; size_t length,capacity; bool owns_data; } agi_list_f64;
#include "../../src/failing.h"
#include "../../src/list_scope.h"
#include "../../src/gpu_matmul.h"
static int calls;
static uint32_t last_policy;
uint32_t agi_accelerator_matmul_f32(const float *left,size_t ll,const float *right,size_t rl,
    size_t m,size_t k,size_t n,uint32_t policy,float *out,size_t cap) {
    last_policy=policy;
    calls++;
    assert(ll==m*k && rl==k*n && cap==m*n);
    for(size_t i=0;i<m;i++) for(size_t j=0;j<n;j++) {
        float sum=0;
        for(size_t t=0;t<k;t++) sum+=left[i*k+t]*right[t*n+j];
        out[i*n+j]=sum;
    }
    return 0;
}
uint32_t agi_runtime_last_error_json(agi_runtime_buffer *out) { (void)out;return 1; }
void agi_buffer_free(agi_runtime_buffer *out) { (void)out; }
int main(int argc,char **argv) {
    double ad[]={1,2,3,4,5,6},bd[]={7,8,9,10,11,12};
    agi_list_f64 a={ad,6,6,false},b={bd,6,6,false};
    if (argc>1) {
        if (!strcmp(argv[1],"shape")) (void)agi_gpu_matmul_f64(a,b,2,2,2,0);
        if (!strcmp(argv[1],"overflow")) (void)agi_gpu_matmul_f64(a,b,INT64_MAX,INT64_MAX,2,0);
        if (!strcmp(argv[1],"nonfinite")) { ad[0]=NAN; (void)agi_gpu_matmul_f64(a,b,2,3,2,0); }
        if (!strcmp(argv[1],"policy")) (void)agi_gpu_matmul_f64(a,b,2,3,2,5);
        return 99;
    }
    agi_list_f64 result=agi_gpu_matmul_f64(a,b,2,3,2,0);
    assert(calls==1 && result.length==4 && result.data[0]==58 && result.data[3]==154);
    assert(last_policy==0);
    for (int64_t policy=3;policy<=4;policy++) {
        result=agi_gpu_matmul_f64(a,b,2,3,2,policy);
        assert(last_policy==(uint32_t)policy && result.length==4 && result.data[3]==154);
    }
    assert(calls==3);
    agi_num_leave(NULL,NULL);
    puts("PASS: GPU bridge shape, length, byte size, finite input and policy checks (ABI mock)");
    return 0;
}
