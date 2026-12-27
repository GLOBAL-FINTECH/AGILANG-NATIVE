/* Dynamic text is immutable and may be aliased. Reclaim allocations made
 * during a scalar/list/void call, retaining an exact returned string in its
 * caller's scope. Composite-returning functions deliberately inherit their
 * caller's scope because embedded pointers may escape. */
typedef struct agi_str_block {
    struct agi_str_block *prev;
    char text[];
} agi_str_block;
#ifdef _MSC_VER
static __declspec(thread) agi_str_block *agi_str_top;
#else
static _Thread_local agi_str_block *agi_str_top;
#endif
static char *agi_str_alloc(size_t size) {
    if (!size || size > SIZE_MAX - sizeof(agi_str_block)) abort();
    agi_str_block *b = (agi_str_block *)malloc(sizeof *b + size);
    if (!b) abort();
    b->prev = agi_str_top;
    agi_str_top = b;
    return b->text;
}
static void agi_str_leave(agi_str_block *mark, const char *keep) {
    agi_str_block *escaped = NULL;
    while (agi_str_top != mark) {
        agi_str_block *b = agi_str_top;
        agi_str_top = b->prev;
        if (b->text == keep) escaped = b;
        else free(b);
    }
    if (escaped) {
        escaped->prev = mark;
        agi_str_top = escaped;
    }
}
