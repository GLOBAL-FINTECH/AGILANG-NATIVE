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
/* The lowest bit of `prev` marks a block that holds a task to stop. */
#define AGI_STR_PREV(b) ((agi_str_block *)((uintptr_t)(b)->prev & ~(uintptr_t)1))
static void (*agi_part_drop)(void *);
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
        agi_str_top = AGI_STR_PREV(b);
        if ((uintptr_t)b->prev & 1) {
            void *part = *(void **)(void *)b->text;
            if (part) agi_part_drop(part);
            free(b);
        } else if (b->text == keep) escaped = b;
        else free(b);
    }
    if (escaped) {
        escaped->prev = mark;
        agi_str_top = escaped;
    }
}
/* Boxes, function values and objects live as long as text does. */
static void *agi_own(int64_t size) {
    if (size < 0 || (uint64_t)size > SIZE_MAX / 2) agi_fail("out of memory");
    return agi_str_alloc(size ? (size_t)size : 1);
}
static void *agi_box(const void *value, size_t size) {
    return memcpy(agi_str_alloc(size), value, size);
}
static void *agi_closure(void *code, size_t count, void **boxes) {
    void **f = (void **)agi_str_alloc((count + 1) * sizeof *f);
    f[0] = code;
    if (count) memcpy(f + 1, boxes, count * sizeof *f);
    return f;
}
