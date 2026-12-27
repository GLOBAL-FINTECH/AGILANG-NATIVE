/* Outer descriptor storage for nested numeric lists. The numeric rows are
 * kept by list_scope.h. Composite-returning functions inherit the caller's
 * scope so returned descriptors and rows survive function/block exit. */
typedef struct agi_nested_block {
    struct agi_nested_block *prev;
    agi_list_f64 rows[];
} agi_nested_block;
#ifdef _MSC_VER
static __declspec(thread) agi_nested_block *agi_nested_top;
#else
static _Thread_local agi_nested_block *agi_nested_top;
#endif
static agi_list_f64 *agi_nested_alloc(size_t n) {
    if (!n || n > (SIZE_MAX - sizeof(agi_nested_block))/sizeof(agi_list_f64)) abort();
    agi_nested_block *b = (agi_nested_block *)malloc(sizeof *b + n*sizeof(agi_list_f64));
    if (!b) abort();
    b->prev = agi_nested_top;
    agi_nested_top = b;
    return b->rows;
}
static void agi_nested_leave(agi_nested_block *mark) {
    while (agi_nested_top != mark) {
        agi_nested_block *b = agi_nested_top;
        agi_nested_top = b->prev;
        free(b);
    }
}
