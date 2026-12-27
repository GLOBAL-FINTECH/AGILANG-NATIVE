/* Worker IDs are generation checked. Each worker receives one numeric context.
 * A channel owns its storage. Try operations never wait on another thread. */
#ifdef _WIN32
#include <process.h>
typedef HANDLE agi_thread;
static SRWLOCK agi_gate = SRWLOCK_INIT;
#define AGI_LOCK() AcquireSRWLockExclusive(&agi_gate)
#define AGI_TRY() TryAcquireSRWLockExclusive(&agi_gate)
#define AGI_UNLOCK() ReleaseSRWLockExclusive(&agi_gate)
#else
#include <pthread.h>
typedef pthread_t agi_thread;
static pthread_mutex_t agi_gate = PTHREAD_MUTEX_INITIALIZER;
#define AGI_LOCK() pthread_mutex_lock(&agi_gate)
#define AGI_TRY() (pthread_mutex_trylock(&agi_gate)==0)
#define AGI_UNLOCK() pthread_mutex_unlock(&agi_gate)
#endif

typedef int64_t (*agi_worker_fn)(int64_t);
typedef struct {
    int64_t id, input, result;
    agi_thread thread;
    agi_worker_fn run;
    bool joining;
} agi_job;

typedef struct {
    int64_t id, value;
    size_t width, capacity, head, count;
    double *data;
} agi_channel;

static agi_job agi_jobs[64];
static agi_channel agi_channels[64];
#ifdef _WIN32
static unsigned __stdcall agi_work(void *p) {
#else
static void *agi_work(void *p) {
#endif
    agi_job *job = (agi_job *)p;
    job->result = job->run(job->input);
#ifdef AGI_AUDIO_THREAD_CLEANUP
    if (!agi_audio_cleanup_thread()) job->result = -1;
#endif
#ifdef AGI_TENSOR_THREAD_CLEANUP
    agi_tensor_cleanup_thread();
#endif
#ifdef AGI_FILE_CACHE_THREAD_CLEANUP
    agi_cache_clear();
#endif
    agi_str_leave(NULL,NULL);
    agi_nested_leave(NULL);
    agi_num_leave(NULL,NULL);
    return 0;
}

static int64_t agi_io_task_spawn(agi_worker_fn fn, int64_t input) {
    int64_t id = -1;
    AGI_LOCK();
    for (int i = 0; i < 64; i++) {
        agi_job *j = &agi_jobs[i];
        if (j->id) continue;
        int64_t next = agi_next_handle((unsigned)i);
        if (next < 1) break;
        j->input = input;
        j->run = fn;
        j->joining = false;
#ifdef _WIN32
        j->thread = (HANDLE)_beginthreadex(NULL, 0, agi_work, j, 0, NULL);
        if (!j->thread) break;
#else
        if (pthread_create(&j->thread, NULL, agi_work, j)) break;
#endif
        id = j->id = next;
        break;
    }
    AGI_UNLOCK();
    return id;
}
static int64_t agi_io_task_join(int64_t id) {
    if (id <= 0) return -1;
    AGI_LOCK();
    agi_job *j = &agi_jobs[id % 64];
    if (j->id != id || j->joining) { AGI_UNLOCK(); return -1; }
    j->joining = true;
    AGI_UNLOCK();
#ifdef _WIN32
    bool ok = GetThreadId(j->thread) != GetCurrentThreadId() &&
              WaitForSingleObject(j->thread, INFINITE) == WAIT_OBJECT_0;
    if (ok) CloseHandle(j->thread);
#else
    bool ok = !pthread_equal(j->thread, pthread_self()) && pthread_join(j->thread, NULL) == 0;
#endif
    AGI_LOCK();
    int64_t rc = -1;
    if (ok) { rc = j->result; j->id = 0; }
    j->joining = false;
    AGI_UNLOCK();
    return rc;
}

static int64_t agi_io_chan_new(int64_t capacity, int64_t width) {
    if (capacity < 1 || width < 1 || capacity > 16777216 / width) return -1;
    double *data = (double *)calloc((size_t)(capacity * width),sizeof(double));
    if (!data) return -1;
    int64_t id = -1;
    AGI_LOCK();
    for (int i = 0; i < 64; i++) {
        agi_channel *q = &agi_channels[i];
        if (q->id) continue;
        int64_t next = agi_next_handle((unsigned)i);
        if (next < 1) break;
        q->capacity = (size_t)capacity;
        q->width = (size_t)width;
        q->count = q->head = 0;
        q->value = 0;
        q->data = data;
        id = q->id = next;
        break;
    }
    AGI_UNLOCK();
    if (id < 0) free(data);
    return id;
}
static bool agi_io_chan_try_send(int64_t id, agi_list_f64 src) {
    if (id <= 0 || !src.data || !AGI_TRY()) return false;
    agi_channel *q = &agi_channels[id%64];
    bool ok = q->id == id && q->count < q->capacity && src.length == q->width;
    if (ok) {
        size_t slot = (q->head + q->count++) % q->capacity;
        memcpy(q->data + slot*q->width,src.data,q->width*sizeof(double));
    }
    AGI_UNLOCK();
    return ok;
}
static bool agi_io_chan_try_recv(int64_t id, agi_list_f64 dst) {
    if (id <= 0 || !dst.data || !AGI_TRY()) return false;
    agi_channel *q = &agi_channels[id%64];
    bool ok = q->id == id && q->count && dst.length == q->width;
    if (ok) {
        memcpy(dst.data,q->data + q->head*q->width,q->width*sizeof(double));
        q->head = (q->head + 1) % q->capacity;
        q->count--;
    }
    AGI_UNLOCK();
    return ok;
}
static bool agi_io_chan_close(int64_t id) {
    if (id <= 0) return false;
    AGI_LOCK();
    agi_channel *q = &agi_channels[id%64];
    bool ok = q->id == id;
    if (ok) { free(q->data); q->data = NULL; q->id = 0; }
    AGI_UNLOCK();
    return ok;
}
/* One synchronized counter per channel, usable as a cancellation flag. */
static int64_t agi_chan_count(int64_t id,int64_t x,int op) {
    if (id <= 0) return -1;
    AGI_LOCK();
    agi_channel *q = &agi_channels[id%64];
    int64_t v = -1;
    if (q->id == id) {
        if (op == 1) q->value = x;
        if (op == 2) q->value = (int64_t)((uint64_t)q->value + (uint64_t)x);
        v = q->value;
    }
    AGI_UNLOCK();
    return v;
}
static int64_t agi_io_atomic_load(int64_t h) {return agi_chan_count(h,0,0);}
static int64_t agi_io_atomic_store(int64_t h,int64_t v) {return agi_chan_count(h,v,1);}
static int64_t agi_io_atomic_add(int64_t h,int64_t v) {return agi_chan_count(h,v,2);}
