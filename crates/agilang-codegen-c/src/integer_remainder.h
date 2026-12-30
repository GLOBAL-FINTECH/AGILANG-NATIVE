/* Signed remainder follows truncation toward zero. Evaluate each input once. */
static int64_t agi_rem_i64(int64_t a, int64_t b) {
    if (b == 0) agi_fail("remainder by zero");
    /* INT64_MIN % -1 is undefined in C even though the remainder is zero. */
    return b == -1 ? 0 : a % b;
}
static uint64_t agi_rem_u64(uint64_t a, uint64_t b) {
    if (b == 0) agi_fail("remainder by zero");
    return a % b;
}
static int64_t agi_div_i64(int64_t a, int64_t b) {
    if (b == 0) agi_fail("division by zero");
    return b == -1 ? (int64_t)(0 - (uint64_t)a) : a / b;
}
static uint64_t agi_div_u64(uint64_t a, uint64_t b) {
    if (b == 0) agi_fail("division by zero");
    return a / b;
}
