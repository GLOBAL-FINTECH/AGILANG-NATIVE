/* Signed remainder follows truncation toward zero. Evaluate each input once. */
static int64_t agi_rem_i64(int64_t a, int64_t b) {
    if (b == 0) { fputs("AGILANG native error: remainder by zero\n", stderr); exit(2); }
    /* INT64_MIN % -1 is undefined in C even though the remainder is zero. */
    return b == -1 ? 0 : a % b;
}
static uint64_t agi_rem_u64(uint64_t a, uint64_t b) {
    if (b == 0) { fputs("AGILANG native error: remainder by zero\n", stderr); exit(2); }
    return a % b;
}
