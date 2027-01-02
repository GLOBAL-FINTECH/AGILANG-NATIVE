/* ABI double for the device-tensor bridge only; this test is not GPU execution. */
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
#include "../../src/gpu_tensor.h"
static float store[8];
static size_t store_len;
static int writes, reads;
static uint32_t next_status;
uint32_t agi_gpu_tensor_new(size_t len, uint64_t *out) {
    if (next_status) return next_status;
    assert(len <= 8);
    store_len = len;
    memset(store, 0, sizeof store);
    *out = 7;
    return 0;
}
uint32_t agi_gpu_tensor_write(uint64_t h, size_t offset, const float *data, size_t len) {
    writes++;
    if (h != 7) return 2;
    if (offset + len > store_len) return 4;
    if (len) memcpy(store + offset, data, len * sizeof(float));
    return 0;
}
uint32_t agi_gpu_tensor_read(uint64_t h, size_t offset, size_t count, float *out, size_t cap) {
    reads++;
    assert(cap >= count);
    if (h != 7) return 2;
    if (offset + count > store_len) return 4;
    memcpy(out, store + offset, count * sizeof(float));
    return 0;
}
static size_t last_offsets[3];
uint32_t agi_gpu_tensor_matmul(uint64_t out, size_t oo, uint64_t a, size_t ao, uint64_t b, size_t bo,
                               size_t m, size_t k, size_t n, uint32_t flags) {
    (void)a; (void)b; (void)m; (void)k; (void)n;
    last_offsets[0] = oo; last_offsets[1] = ao; last_offsets[2] = bo;
    return out == 7 && flags <= 3 ? 0 : 2;
}
static double last_scalar[6];
static uint64_t last_step;
uint32_t agi_gpu_tensor_fill(uint64_t h, size_t offset, size_t count, double value) {
    if (h != 7) return 2;
    if (offset + count > store_len) return 4;
    for (size_t i = 0; i < count; i++) store[offset + i] = (float)value;
    return 0;
}
uint32_t agi_gpu_tensor_axpy(uint64_t y, size_t yo, uint64_t x, size_t xo, size_t count, double alpha) {
    (void)yo; (void)xo; (void)count;
    last_scalar[0] = alpha;
    return y == 7 && x != 7 ? 0 : 1;
}
static uint64_t last_handles[16];
static size_t last_counts[2];
static double last_args[32];
uint32_t agi_gpu_tensor_kernel(uint32_t op, const uint64_t *hs, size_t nh, const double *args, size_t na) {
    last_counts[0] = nh; last_counts[1] = na;
    memcpy(last_handles, hs, nh * sizeof *hs);
    if (na) memcpy(last_args, args, na * sizeof *args);
    return op == 15 ? 0 : 1;
}
uint32_t agi_gpu_tensor_adamw(uint64_t p, uint64_t g, uint64_t m, uint64_t v, size_t offset, size_t count,
                              uint64_t step, double lr, double b1, double b2, double eps, double wd) {
    (void)g; (void)m; (void)v; (void)offset; (void)count;
    last_step = step;
    last_scalar[1] = lr; last_scalar[2] = b1; last_scalar[3] = b2; last_scalar[4] = eps; last_scalar[5] = wd;
    return p == 7 ? 0 : 2;
}
uint32_t agi_gpu_tensor_release(uint64_t h) { return h == 7 ? 0 : 2; }
uint64_t agi_gpu_tensor_count(void) { return 1; }
int main(void) {
    next_status = 13;
    assert(agi_io_gpu_tensor_new(4) == -13 && agi_io_gpu_tensor_status() == 13);
    next_status = 0;
    assert(agi_io_gpu_tensor_new(0) == -1 && agi_io_gpu_tensor_new(-5) == -1);
    int64_t h = agi_io_gpu_tensor_new(4);
    assert(h == 7 && agi_io_gpu_tensor_status() == 0);
    double xd[] = {9, 1.25, -2.5, 99};
    agi_list_f64 xs = {xd, 4, 4, false};
    /* Source sub-range xs[1..3) lands at tensor offset 1. */
    assert(agi_io_gpu_tensor_write(h, 1, xs, 1, 2) == 0);
    assert(store[0] == 0 && store[1] == 1.25f && store[2] == -2.5f && store[3] == 0);
    /* Source ranges, signs and values are checked before the ABI is called. */
    int before = writes;
    assert(agi_io_gpu_tensor_write(h, 0, xs, 3, 2) == 4);
    assert(agi_io_gpu_tensor_write(h, 0, xs, 5, 0) == 4);
    assert(agi_io_gpu_tensor_write(h, -1, xs, 0, 1) == 1);
    assert(agi_io_gpu_tensor_write(h, 0, xs, -1, 1) == 1);
    xd[0] = NAN;
    assert(agi_io_gpu_tensor_write(h, 0, xs, 0, 1) == 1);
    xd[0] = 1e39;
    assert(agi_io_gpu_tensor_write(h, 0, xs, 0, 1) == 1 && agi_io_gpu_tensor_status() == 1);
    assert(writes == before);
    /* ABI statuses pass through. */
    assert(agi_io_gpu_tensor_write(h, 3, xs, 1, 2) == 4 && agi_io_gpu_tensor_status() == 4);
    agi_list_f64 r = agi_io_gpu_tensor_read(h, 0, 4);
    assert(r.length == 4 && r.data[1] == 1.25 && r.data[2] == -2.5 && agi_io_gpu_tensor_status() == 0);
    r = agi_io_gpu_tensor_read(h, 2, 4);
    assert(r.length == 0 && !r.data && agi_io_gpu_tensor_status() == 4);
    r = agi_io_gpu_tensor_read(h, 0, 0);
    assert(r.length == 0 && agi_io_gpu_tensor_status() == 1);
    assert(agi_io_gpu_tensor_matmul(h, 0, h, 0, h, 0, 1, 1, 1, 4) == 1);
    assert(agi_io_gpu_tensor_matmul(h, 0, h, 0, h, 0, 0, 1, 1, 0) == 1);
    assert(agi_io_gpu_tensor_matmul(h, -1, h, 0, h, 0, 1, 1, 1, 0) == 1);
    assert(agi_io_gpu_tensor_matmul(h, 0, h, 0, h, -2, 1, 1, 1, 0) == 1);
    assert(agi_io_gpu_tensor_matmul(h, 1, h, 2, h, 3, 1, 1, 1, 3) == 0);
    assert(last_offsets[0] == 1 && last_offsets[1] == 2 && last_offsets[2] == 3);
    /* Strided write: every third value from xs[1]. */
    double sd[] = {0, 10, 0, 0, 20, 0, 0, 30, 0, 0};
    agi_list_f64 strided = {sd, 10, 10, false};
    assert(agi_io_gpu_tensor_write_strided(h, 0, strided, 1, 3, 3) == 0);
    assert(store[0] == 10 && store[1] == 20 && store[2] == 30);
    before = writes;
    assert(agi_io_gpu_tensor_write_strided(h, 0, strided, 1, 3, 4) == 4);
    assert(agi_io_gpu_tensor_write_strided(h, 0, strided, 10, 1, 1) == 4);
    assert(agi_io_gpu_tensor_write_strided(h, 0, strided, 0, 0, 1) == 1);
    sd[4] = NAN;
    assert(agi_io_gpu_tensor_write_strided(h, 0, strided, 1, 3, 3) == 1);
    assert(writes == before);
    assert(agi_io_gpu_tensor_write_strided(h, 0, strided, 9, 5, 1) == 0 && store[0] == 0);
    /* read_into writes into the caller's list in place and leaves it alone on failure. */
    double dd[] = {-1, -1, -1, -1, -1};
    agi_list_f64 into = {dd, 5, 5, false};
    assert(agi_io_gpu_tensor_read_into(h, 0, 3, into, 1) == 0 && dd[0] == -1 && dd[1] == 0 && dd[2] == 20 && dd[3] == 30 && dd[4] == -1);
    assert(agi_io_gpu_tensor_read_into(h, 0, 3, into, 3) == 4 && dd[3] == 30);
    assert(agi_io_gpu_tensor_read_into(h, 2, 3, into, 0) == 4 && dd[0] == -1);
    assert(agi_io_gpu_tensor_read_into(h, 0, 2, into, -1) == 1);
    /* Fill, axpy and AdamW pass their scalars through; signs are checked here. */
    assert(agi_io_gpu_tensor_fill(h, 1, 2, 4.5) == 0 && store[1] == 4.5f && store[2] == 4.5f);
    assert(agi_io_gpu_tensor_fill(h, -1, 1, 0) == 1 && agi_io_gpu_tensor_fill(h, 0, -1, 0) == 1);
    assert(agi_io_gpu_tensor_axpy(h, 0, 3, 0, 4, -0.25) == 0 && last_scalar[0] == -0.25);
    assert(agi_io_gpu_tensor_axpy(h, 0, h, 0, 4, 1) == 1 && agi_io_gpu_tensor_axpy(h, 0, 3, -1, 4, 1) == 1);
    assert(agi_io_gpu_tensor_adamw(h, 2, 3, 4, 0, 4, 9, 0.01, 0.9, 0.999, 1e-8, 0.1) == 0);
    assert(last_step == 9 && last_scalar[1] == 0.01 && last_scalar[3] == 0.999 && last_scalar[5] == 0.1);
    assert(agi_io_gpu_tensor_adamw(h, 2, 3, 4, 0, 4, 0, 0.01, 0.9, 0.999, 1e-8, 0) == 1);
    assert(agi_io_gpu_tensor_adamw(h, 2, 3, 0, 0, 4, 1, 0.01, 0.9, 0.999, 1e-8, 0) == 1);
    /* Kernels pass whole positive handles and their arguments through unchanged. */
    double kh[] = {7, 3, 12}, ka[] = {0, 1.5, -2};
    agi_list_f64 khs = {kh, 3, 3, false}, kas = {ka, 3, 3, false}, none = {NULL, 0, 0, false};
    assert(agi_io_gpu_tensor_kernel(15, khs, kas) == 0 && last_counts[0] == 3 && last_counts[1] == 3);
    assert(last_handles[0] == 7 && last_handles[2] == 12 && last_args[1] == 1.5 && last_args[2] == -2);
    assert(agi_io_gpu_tensor_kernel(15, khs, none) == 0 && last_counts[1] == 0);
    assert(agi_io_gpu_tensor_kernel(4, khs, kas) == 1);
    assert(agi_io_gpu_tensor_kernel(0, khs, kas) == 1 && agi_io_gpu_tensor_kernel(15, none, kas) == 1);
    kh[1] = 2.5;
    assert(agi_io_gpu_tensor_kernel(15, khs, kas) == 1);
    kh[1] = 0;
    assert(agi_io_gpu_tensor_kernel(15, khs, kas) == 1);
    assert(agi_io_gpu_tensor_release(8) == 2 && agi_io_gpu_tensor_release(0) == 1);
    assert(agi_io_gpu_tensor_release(h) == 0 && agi_io_gpu_tensor_count() == 1);
    agi_num_leave(NULL, NULL);
    puts("PASS: GPU device-tensor bridge ranges, conversions and statuses (ABI mock)");
    return 0;
}
