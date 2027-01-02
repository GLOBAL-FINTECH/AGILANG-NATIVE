/* Loops over numbers in the order of the native backend, which works on
 * several at a time: results have the same bits. */
#ifdef _WIN32
static int64_t agi_io_cpu_count(void) {
    DWORD n = GetActiveProcessorCount(ALL_PROCESSOR_GROUPS);
    return n < 1 ? 1 : (int64_t)n;
}
#else
#include <unistd.h>
static int64_t agi_io_cpu_count(void) {
    long n = sysconf(_SC_NPROCESSORS_ONLN);
    return n < 1 ? 1 : (int64_t)n;
}
#endif
static double agi_io_vec_dot(const double *x, const double *y, int64_t n) {
    double s[8] = {0};
    int64_t i = 0;
    for (; i + 8 <= n; i += 8)
        for (int j = 0; j < 8; j++) s[j] += x[i+j] * y[i+j];
    double sum = ((s[0]+s[2]) + (s[4]+s[6])) + ((s[1]+s[3]) + (s[5]+s[7]));
    for (; i < n; i++) sum += x[i] * y[i];
    return sum;
}
static double agi_io_vec_dot32(const float *x, const float *y, int64_t n) {
    float s[16] = {0}, t[4];
    int64_t i = 0;
    for (; i + 16 <= n; i += 16)
        for (int j = 0; j < 16; j++) s[j] += x[i+j] * y[i+j];
    for (int j = 0; j < 4; j++) t[j] = (s[j]+s[j+4]) + (s[j+8]+s[j+12]);
    float sum = ((t[0] + t[1]) + t[2]) + t[3];
    for (; i < n; i++) sum += x[i] * y[i];
    return sum;
}
#define AGI_VEC_ADD(name, type) \
static void name(type *y, const type *x, int64_t step, const type *f, int64_t rows, int64_t n) { \
    if (rows != 1 && rows != 4) agi_io_fail("vec_add takes 1 or 4 rows"); \
    for (int64_t i = 0; i < n; i++) { \
        type sum = y[i]; \
        for (int64_t r = 0; r < rows; r++) sum += f[r] * x[r*step + i]; \
        y[i] = sum; \
    } \
}
AGI_VEC_ADD(agi_io_vec_add, double)
AGI_VEC_ADD(agi_io_vec_add32, float)
AGI_VEC_ADD(agi_io_vec_axpy, double)
