/* Tests the actual generated-C packed tensor implementation independently
 * of the Rust toolchain, GPU availability or a pretrained checkpoint. */
#include <assert.h>
#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <time.h>

typedef struct { double *data; size_t length, capacity; bool owns_data; } agi_list_f64;
static void agi_io_fail(const char *message) {
    fprintf(stderr, "%s\n", message);
    abort();
}
#include "../../src/handle_ids.h"
#ifdef AGI_PACKED_HEADER
#include AGI_PACKED_HEADER
#else
#include "../../src/tensor_.h"
#endif

static agi_list_f64 view(double *p, size_t n) {
    return (agi_list_f64){p,n,n,false};
}
static uint32_t random_state = 15937;
static double sample(void) {
    random_state = random_state*1664525u+1013904223u;
    return ((double)(random_state >> 16)-32768.0)/4096.0;
}
static void check_shape(size_t rows, size_t cols, int bits) {
    double *w = malloc(rows*cols*sizeof *w);
    double *x = malloc(cols*sizeof *x);
    double *y = malloc(rows*sizeof *y);
    assert(w && x && y);
    for (size_t i=0;i<rows*cols;i++) w[i] = sample();
    for (size_t i=0;i<cols;i++) x[i] = sample();
    int64_t h = agi_io_tensor_pack(view(w,rows*cols),bits);
    assert(h>0);
    size_t expected = bits==4 ? (rows*cols+1)/2 : rows*cols*(size_t)(bits/8);
    assert((size_t)agi_io_tensor_bytes(h)==expected);
    for (int repeat=0;repeat<3;repeat++) {
        assert(agi_io_tensor_matvec(h,view(x,cols),view(y,rows)));
        for (size_t r=0;r<rows;r++) {
            double reference=0;
            for (size_t c=0;c<cols;c++)
                reference += agi_io_tensor_get(h,(int64_t)(r*cols+c))*x[c];
            assert(fabs(y[r]-reference)<=1e-12*(1.0+fabs(reference)));
        }
        for (size_t i=0;i<cols;i++) x[i]=sample();
    }
    assert(agi_io_tensor_release(h));
    assert(!agi_io_tensor_release(h));
    free(w); free(x); free(y);
}
static void reject_bad_views(void) {
    double weights[]={-7,0,7,1,2,3};
    double b[]={1,2,3,4,5,6};
    double original[6];
    memcpy(original,b,sizeof b);
    int64_t h=agi_io_tensor_pack(view(weights,6),4);
    assert(h>0);
    assert(!agi_io_tensor_matvec(h,view(b,3),view(b+1,2)));
    assert(!agi_io_tensor_matvec(h,view(b+1,3),view(b,2)));
    assert(!agi_io_tensor_matvec(h,view(b,3),view(b,2)));
    assert(!agi_io_tensor_matvec(h,view(b,0),view(b+3,2)));
    assert(!agi_io_tensor_matvec(h,view(b,4),view(b+4,2)));
    assert(!agi_io_tensor_matvec(h,view(b,3),view(b+3,1)));
    assert(!memcmp(b,original,sizeof b));
    assert(agi_io_tensor_matvec(h,view(b,3),view(b+3,2)));
    assert(b[3]==14 && b[4]==14);
    assert(agi_io_tensor_release(h));
}
static void special_values(void) {
    double w[]={0,0,0};
    double x[]={1,2,3}, y[]={-1};
    for (int bits=4; bits<=32; bits*=2) {
        if (bits==16) continue;
        int64_t h=agi_io_tensor_pack(view(w,3),bits);
        assert(h>0);
        assert(agi_io_tensor_matvec(h,view(x,3),view(y,1)) && y[0]==0);
        x[1]=INFINITY;
        assert(agi_io_tensor_matvec(h,view(x,3),view(y,1)) && isnan(y[0]));
        x[1]=2;
        assert(agi_io_tensor_release(h));
    }
    w[0]=NAN;
    assert(agi_io_tensor_pack(view(w,3),4)==-1);
}
static void benchmark(void) {
    const size_t n=1024;
    double *w=malloc(n*n*sizeof *w), *x=malloc(n*sizeof *x), *y=malloc(n*sizeof *y);
    assert(w && x && y);
    for (size_t i=0;i<n*n;i++) w[i]=sample();
    for (size_t i=0;i<n;i++) x[i]=sample();
    for (int bits=4; bits<=32; bits*=2) {
        if (bits==16) continue;
        int64_t h=agi_io_tensor_pack(view(w,n*n),bits);
        assert(h>0);
        assert(agi_io_tensor_matvec(h,view(x,n),view(y,n)));
        clock_t start=clock();
        double checksum=0;
        for(int i=0;i<80;i++) {
            x[i%n]+=0.001;
            assert(agi_io_tensor_matvec(h,view(x,n),view(y,n)));
            checksum+=y[i%n];
        }
        printf("%d-bit: %.3f ms/matvec, checksum %.9g\n",bits,
                 1000.0*(double)(clock()-start)/CLOCKS_PER_SEC/80,checksum);
        assert(agi_io_tensor_release(h));
    }
    free(w); free(x); free(y);
}
int main(int argc,char **argv) {
    if (argc==2 && !strcmp(argv[1],"--bench")) { benchmark(); return 0; }
    size_t dims[]={1,2,3,4,5,7,8,15,16,17,31,32,33,127};
    int formats[]={4,8,32};
    for (size_t b=0;b<3;b++)
        for (size_t r=0;r<sizeof dims/sizeof *dims;r++)
            for (size_t c=0;c<sizeof dims/sizeof *dims;c++)
                check_shape(dims[r],dims[c],formats[b]);
    reject_bad_views();
    special_values();
    agi_tensor_cleanup_thread();
    puts("PASS: 588 packed matrix shapes, 3 passes each, overlapping views and special values");
    return 0;
}
