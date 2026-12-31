/* Tasks of one thread that take turns. Portable C cannot switch stacks, so
 * each task is a thread of the system and exactly one of them runs at a time.
 * What a task leaves behind is linked to it until `co_adopt` takes it over. */
#ifdef _WIN32
#include <process.h>
typedef CRITICAL_SECTION agi_co_lock;
typedef CONDITION_VARIABLE agi_co_signal;
#define AGI_CO_ENTER(l) EnterCriticalSection(l)
#define AGI_CO_LEAVE(l) LeaveCriticalSection(l)
#define AGI_CO_WAIT(s, l) SleepConditionVariableCS(s, l, INFINITE)
#define AGI_CO_WAKE(s) WakeAllConditionVariable(s)
#else
#include <pthread.h>
typedef pthread_mutex_t agi_co_lock;
typedef pthread_cond_t agi_co_signal;
#define AGI_CO_ENTER(l) pthread_mutex_lock(l)
#define AGI_CO_LEAVE(l) pthread_mutex_unlock(l)
#define AGI_CO_WAIT(s, l) pthread_cond_wait(s, l)
#define AGI_CO_WAKE(s) pthread_cond_broadcast(s)
#endif
typedef struct {
    void *f;
    bool running, finished, started, stopped;
    agi_co_lock lock;
    agi_co_signal signal;
    agi_str_block *text;
    agi_num_block *numbers;
    agi_nested_block *nested;
    void **part; /* where the scope that owns the task keeps it */
} agi_co;
static AGI_ERROR_TLS agi_co *agi_co_now;

/* Lets the other side run, then waits until it gives the turn back. */
static void agi_co_turn(agi_co *c, bool to_task) {
    AGI_CO_ENTER(&c->lock);
    c->running = to_task;
    AGI_CO_WAKE(&c->signal);
    while (c->running == to_task) AGI_CO_WAIT(&c->signal, &c->lock);
    AGI_CO_LEAVE(&c->lock);
}
static void agi_co_end(agi_co *c) {
    AGI_CO_ENTER(&c->lock);
    c->text = agi_str_top;
    c->numbers = agi_num_top;
    c->nested = agi_nested_top;
    c->finished = true;
    c->running = false;
    AGI_CO_WAKE(&c->signal);
    AGI_CO_LEAVE(&c->lock);
}
#ifdef _WIN32
static unsigned __stdcall agi_co_body(void *p) {
#else
static void *agi_co_body(void *p) {
#endif
    agi_co *c = (agi_co *)p;
    agi_co_now = c;
    AGI_CO_ENTER(&c->lock);
    while (!c->running) AGI_CO_WAIT(&c->signal, &c->lock);
    AGI_CO_LEAVE(&c->lock);
    agi_try(c->f);
    agi_co_end(c);
    return 0;
}
static int64_t agi_io_co_new(void *f) {
    agi_co *c = (agi_co *)calloc(1, sizeof *c);
    if (!c) agi_fail("out of memory");
    c->f = f;
#ifdef _WIN32
    InitializeCriticalSection(&c->lock);
    InitializeConditionVariable(&c->signal);
#else
    pthread_mutex_init(&c->lock, NULL);
    pthread_cond_init(&c->signal, NULL);
#endif
    return (int64_t)(intptr_t)c;
}
/* Runs the task until it yields or ends; true once it has ended. */
static bool agi_io_co_resume(int64_t id) {
    agi_co *c = (agi_co *)(intptr_t)id;
    if (c->finished) return true;
    if (!c->started) {
        c->started = true;
#ifdef _WIN32
        uintptr_t thread = _beginthreadex(NULL, 0, agi_co_body, c, 0, NULL);
        if (!thread) agi_fail("cannot start a task");
        CloseHandle((HANDLE)thread);
#else
        pthread_t thread;
        if (pthread_create(&thread, NULL, agi_co_body, c)) agi_fail("cannot start a task");
        pthread_detach(thread);
#endif
    }
    agi_co_turn(c, true);
    return c->finished;
}
static void agi_io_co_yield(void) {
    agi_co *c = agi_co_now;
    if (!c) return;
    agi_co_turn(c, false);
    if (!c->stopped) return;
    agi_co_end(c);
#ifdef _WIN32
    _endthreadex(0);
#else
    pthread_exit(NULL);
#endif
}
static int64_t agi_io_co_current(void) { return (int64_t)(intptr_t)agi_co_now; }
static void agi_io_co_adopt(int64_t id) {
    agi_co *c = (agi_co *)(intptr_t)id;
#define AGI_CO_TAKE(type, own, top) \
    if (own) { type *last = own; while (last->prev) last = last->prev; last->prev = top; top = own; }
    if (c->text) {
        agi_str_block *last = c->text;
        while (AGI_STR_PREV(last)) last = AGI_STR_PREV(last);
        last->prev = (agi_str_block *)((uintptr_t)agi_str_top | ((uintptr_t)last->prev & 1));
        agi_str_top = c->text;
    }
    if (c->part) *c->part = NULL;
    AGI_CO_TAKE(agi_num_block, c->numbers, agi_num_top)
    AGI_CO_TAKE(agi_nested_block, c->nested, agi_nested_top)
    AGI_CO_ENTER(&c->lock); /* the task's thread has let go of it */
    AGI_CO_LEAVE(&c->lock);
#ifdef _WIN32
    DeleteCriticalSection(&c->lock);
#else
    pthread_mutex_destroy(&c->lock);
    pthread_cond_destroy(&c->signal);
#endif
    free(c);
}
/* Stops a task that nobody can resume any more. What it made goes to the
 * scope that is being released. */
static void agi_co_drop(void *p) {
    agi_co *c = (agi_co *)p;
    c->part = NULL;
    if (c->started && !c->finished) {
        c->stopped = true;
        agi_co_turn(c, true);
    }
    agi_io_co_adopt((int64_t)(intptr_t)c);
}
/* A task that belongs to the scope it is made in. */
static int64_t agi_io_co_part(void *f) {
    int64_t id = agi_io_co_new(f);
    void **part = (void **)(void *)agi_str_alloc(sizeof *part);
    agi_part_drop = agi_co_drop;
    *part = (void *)(intptr_t)id;
    ((agi_co *)(intptr_t)id)->part = part;
    agi_str_top->prev = (agi_str_block *)((uintptr_t)agi_str_top->prev | 1);
    return id;
}
/* Ends a task and releases all that it has made. */
static void agi_io_co_drop(int64_t id) {
    agi_co *c = (agi_co *)(intptr_t)id;
    if (c->part) *c->part = NULL;
    c->part = NULL;
    if (c->started && !c->finished) {
        c->stopped = true;
        agi_co_turn(c, true);
    }
    agi_str_block *text = agi_str_top;
    agi_num_block *numbers = agi_num_top;
    agi_nested_block *nested = agi_nested_top;
    agi_str_top = c->text;
    agi_num_top = c->numbers;
    agi_nested_top = c->nested;
    c->text = NULL;
    c->numbers = NULL;
    c->nested = NULL;
    agi_str_leave(NULL, NULL);
    agi_num_leave(NULL, NULL);
    agi_nested_leave(NULL);
    agi_str_top = text;
    agi_num_top = numbers;
    agi_nested_top = nested;
    agi_io_co_adopt(id);
}
