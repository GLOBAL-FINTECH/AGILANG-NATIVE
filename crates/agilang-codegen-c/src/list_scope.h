/* A numeric list may have aliases in its caller or an active for-in loop.
 * Retain old blocks across growth, then reclaim them at function return.
 * The compiler copies returned borrowed lists before leaving the scope. */
typedef struct agi_num_block {
    struct agi_num_block *prev;
    double values[];
} agi_num_block;
#ifdef _MSC_VER
static __declspec(thread) agi_num_block *agi_num_top;
#else
static _Thread_local agi_num_block *agi_num_top;
#endif

static double *agi_num_alloc(size_t count) {
    if (count > (SIZE_MAX - sizeof(agi_num_block)) / sizeof(double)) abort();
    agi_num_block *b = (agi_num_block *)malloc(sizeof *b + count * sizeof(double));
    if (!b) abort();
    b->prev = agi_num_top;
    agi_num_top = b;
    return b->values;
}

static void agi_num_leave(agi_num_block *mark, const double *keep) {
    agi_num_block *escaped = NULL;
    while (agi_num_top != mark) {
        agi_num_block *b = agi_num_top;
        agi_num_top = b->prev;
        if (b->values == keep) escaped = b;
        else free(b);
    }
    if (escaped) {
        escaped->prev = mark;
        agi_num_top = escaped;
    }
}
