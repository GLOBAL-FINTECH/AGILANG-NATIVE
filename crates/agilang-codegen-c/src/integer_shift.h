/* Shifts by a count outside 0..width-1 stop the program, like remainder by
   zero: C leaves them undefined. Left shifts run on the unsigned bits, so a
   signed value wraps instead of overflowing; signed right shifts copy the
   sign bit (arithmetic shift) on every target. */
static void agi_shift_count_error(int64_t n, int width) {
#ifdef AGILANG_KERNEL
    (void)n, (void)width;
    agi_fail("shift count");
#else
    char message[64];
    snprintf(message, sizeof message, "shift count %lld outside 0..%d", (long long)n, width - 1);
    agi_fail(message);
#endif
}
static int64_t agi_shl_i64(int64_t a, int64_t n) {
    if (n < 0 || n > 63) agi_shift_count_error(n, 64);
    return (int64_t)((uint64_t)a << n);
}
static int64_t agi_shr_i64(int64_t a, int64_t n) {
    if (n < 0 || n > 63) agi_shift_count_error(n, 64);
    return a < 0 ? (int64_t)~(~(uint64_t)a >> n) : (int64_t)((uint64_t)a >> n);
}
static int32_t agi_shl_i32(int32_t a, int64_t n) {
    if (n < 0 || n > 31) agi_shift_count_error(n, 32);
    return (int32_t)((uint32_t)a << n);
}
static int32_t agi_shr_i32(int32_t a, int64_t n) {
    if (n < 0 || n > 31) agi_shift_count_error(n, 32);
    return a < 0 ? (int32_t)~(~(uint32_t)a >> n) : (int32_t)((uint32_t)a >> n);
}
static uint64_t agi_shl_u64(uint64_t a, int64_t n) {
    if (n < 0 || n > 63) agi_shift_count_error(n, 64);
    return a << n;
}
static uint64_t agi_shr_u64(uint64_t a, int64_t n) {
    if (n < 0 || n > 63) agi_shift_count_error(n, 64);
    return a >> n;
}
static uint32_t agi_shl_u32(uint32_t a, int64_t n) {
    if (n < 0 || n > 31) agi_shift_count_error(n, 32);
    return a << n;
}
static uint32_t agi_shr_u32(uint32_t a, int64_t n) {
    if (n < 0 || n > 31) agi_shift_count_error(n, 32);
    return a >> n;
}
/* 8 and 16 bit values; the caller casts the result back to their type. */
static int64_t agi_shl_small(int64_t a, int64_t n, int width) {
    if (n < 0 || n >= width) agi_shift_count_error(n, width);
    return (int64_t)((uint64_t)a << n);
}
static int64_t agi_shr_small(int64_t a, int64_t n, int width) {
    if (n < 0 || n >= width) agi_shift_count_error(n, width);
    return a < 0 ? (int64_t)~(~(uint64_t)a >> n) : (int64_t)((uint64_t)a >> n);
}
