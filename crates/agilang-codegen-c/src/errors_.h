/* Errors that `try` can catch. Each `try` keeps where to continue; the text of
 * the newest error belongs to the scope that catches it. */
#include <setjmp.h>
#ifdef _MSC_VER
#define AGI_ERROR_TLS __declspec(thread)
#else
#define AGI_ERROR_TLS _Thread_local
#endif
typedef struct agi_jump {
    struct agi_jump *prev;
    jmp_buf at;
} agi_jump;
static AGI_ERROR_TLS agi_jump *agi_jump_top;
static AGI_ERROR_TLS const char *agi_error_kind = "";
static AGI_ERROR_TLS const char *agi_error_message = "";
static char *agi_str_alloc(size_t size);

static void agi_throw(const char *kind, const char *message) {
    if (!agi_jump_top) {
        fprintf(stderr, "AGILANG native error: %s\n", message);
        exit(2);
    }
    agi_error_kind = kind;
    agi_error_message = message;
    longjmp(agi_jump_top->at, 1);
}
static void agi_fail(const char *message) {
    if (agi_jump_top) {
        size_t n = strlen(message) + 1;
        char *copy = agi_str_alloc(n);
        memcpy(copy, message, n);
        message = copy;
    }
    agi_throw("runtime", message);
}
/* What the function returned, or -1 after an error. */
static int64_t agi_try(void *f) {
    agi_jump here;
    here.prev = agi_jump_top;
    agi_jump_top = &here;
    if (setjmp(here.at) == 0) {
        int64_t how = ((int64_t (*)(void **))*(void **)f)((void **)f);
        agi_jump_top = here.prev;
        return how;
    }
    agi_jump_top = here.prev;
    return -1;
}
