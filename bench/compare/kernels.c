// The kernels of bench/loops/loops.agi in C (also built as C++).
// KERNEL=name runs one; each prints "name checksum ms".
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static int64_t ms_since(struct timespec *t) {
    struct timespec n;
    clock_gettime(CLOCK_MONOTONIC, &n);
    return (int64_t)(n.tv_sec - t->tv_sec) * 1000 + (n.tv_nsec - t->tv_nsec) / 1000000;
}

static int64_t sum_loop(int64_t n) {
    int64_t s = 0;
    for (int64_t i = 0; i < n; i++) s += (i * 3) ^ (i >> 2);
    return s;
}

static int64_t sieve(int64_t n) {
    unsigned char *flags = (unsigned char *)malloc(n);
    memset(flags, 1, n);
    int64_t count = 0;
    for (int64_t i = 2; i < n; i++) {
        if (flags[i]) {
            count++;
            for (int64_t j = i * i; j < n; j += i) flags[j] = 0;
        }
    }
    free(flags);
    return count;
}

static double matmul(int64_t n) {
    double *a = (double *)malloc(8 * n * n), *b = (double *)malloc(8 * n * n), *c = (double *)calloc(n * n, 8);
    for (int64_t i = 0; i < n * n; i++) {
        a[i] = (double)(i % 7) * 0.5;
        b[i] = (double)(i % 5) * 0.25;
    }
    for (int64_t i = 0; i < n; i++)
        for (int64_t k = 0; k < n; k++) {
            double x = a[i * n + k];
            for (int64_t j = 0; j < n; j++) c[i * n + j] = c[i * n + j] + x * b[k * n + j];
        }
    double s = 0;
    for (int64_t i = 0; i < n * n; i++) s += c[i];
    free(a); free(b); free(c);
    return s;
}

static int64_t fib(int64_t n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }

static int64_t bytes_loop(int64_t n) {
    unsigned char *buf = (unsigned char *)malloc(n);
    for (int64_t i = 0; i < n; i++) buf[i] = (unsigned char)((i * 31 + 7) & 255);
    int64_t h = 5381;
    for (int64_t i = 0; i < n; i++) h = (h * 33 + buf[i]) & 0xffffffff;
    free(buf);
    return h;
}

// Read at run time, so the compiler cannot work the answers out while it
// compiles (gcc did for sum and fib).
static volatile int64_t one = 1;

int main(void) {
    const char *pick = getenv("KERNEL");
    if (!pick) pick = "all";
    struct timespec t;
#define RUN(name, expr, fmt) \
    if (!strcmp(pick, "all") || !strcmp(pick, name)) { \
        clock_gettime(CLOCK_MONOTONIC, &t); \
        long long result = expr; \
        long long took = (long long)ms_since(&t); \
        printf("%s " fmt " %lld ms\n", name, result, took); \
    }
    RUN("sum", (long long)sum_loop(200000000 * one), "%lld")
    RUN("sieve", (long long)sieve(20000000 * one), "%lld")
    RUN("matmul", (long long)matmul(300 * one), "%lld")
    RUN("fib", (long long)fib(32 * one), "%lld")
    RUN("bytes", (long long)bytes_loop(100000000 * one), "%lld")
    return 0;
}
