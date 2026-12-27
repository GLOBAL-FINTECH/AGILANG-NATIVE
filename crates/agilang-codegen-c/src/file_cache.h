/* Per-thread LRU of immutable decoded file ranges. Cache copies never belong
 * to an AGILANG call scope. Writes through native I/O invalidate every thread's
 * cache lazily; external file changes require explicit clearing. */
#ifdef _MSC_VER
#define AGI_CACHE_TLS __declspec(thread)
static volatile LONG64 agi_cache_generation;
static uint64_t agi_cache_epoch(void) {
    return (uint64_t)InterlockedCompareExchange64(&agi_cache_generation,0,0);
}
static uint64_t agi_cache_changed(void) { return (uint64_t)InterlockedIncrement64(&agi_cache_generation); }
#else
#include <stdatomic.h>
#define AGI_CACHE_TLS _Thread_local
static _Atomic uint64_t agi_cache_generation;
static uint64_t agi_cache_epoch(void) {
    return atomic_load(&agi_cache_generation);
}
static uint64_t agi_cache_changed(void) { return atomic_fetch_add(&agi_cache_generation,1) + 1; }
#endif

typedef struct agi_file_cache_entry {
    struct agi_file_cache_entry *next;
    int64_t offset, count;
    bool floats;
    size_t length, cost;
    double data[];
} agi_file_cache_entry;
static AGI_CACHE_TLS agi_file_cache_entry *agi_file_cache_head;
static AGI_CACHE_TLS size_t agi_file_cache_limit, agi_file_cache_used, agi_file_cache_entries;
static AGI_CACHE_TLS uint64_t agi_file_cache_seen;
static AGI_CACHE_TLS int64_t agi_file_cache_hit_count;

static void agi_cache_clear(void) {
    while (agi_file_cache_head) {
        agi_file_cache_entry *e = agi_file_cache_head;
        agi_file_cache_head = e->next;
        free(e);
    }
    agi_file_cache_used = 0;
    agi_file_cache_entries = 0;
    agi_file_cache_seen = agi_cache_epoch();
}
#define AGI_FILE_CACHE_THREAD_CLEANUP 1
static void agi_io_file_cache_clear(void) { agi_cache_clear(); }

static int64_t agi_io_file_cache_configure(int64_t max_bytes) {
    if (max_bytes < 0 || (uint64_t)max_bytes > SIZE_MAX) return -1;
    agi_cache_clear();
    agi_file_cache_limit = (size_t)max_bytes;
    agi_file_cache_hit_count = 0;
    return 0;
}
static int64_t agi_io_file_cache_hits(void) { return agi_file_cache_hit_count; }
static int64_t agi_io_file_cache_bytes(void) { return (int64_t)agi_file_cache_used; }

static const char *agi_cache_path(const agi_file_cache_entry *e) {
    return (const char *)(e->data + e->length);
}
static agi_list_f64 agi_cache_find(const char *path, int64_t offset, int64_t count,
                                  bool floats, bool *found) {
    agi_list_f64 empty = {0};
    *found = false;
    if (!agi_file_cache_limit) return empty;
    if (agi_file_cache_seen != agi_cache_epoch()) agi_cache_clear();
    agi_file_cache_entry **link = &agi_file_cache_head;
    while (*link) {
        agi_file_cache_entry *e = *link;
        size_t start = 0, length = e->length;
        bool matches = e->offset == offset && e->count == count;
        /* A fully contained, equally aligned float window can reuse the
         * decoded parent range without seeking or decoding again. */
        if (!matches && floats && e->floats && offset >= 0 && count >= 0 &&
            offset >= e->offset) {
            uint64_t delta = (uint64_t)offset - (uint64_t)e->offset;
            if (delta % 4 == 0 && delta / 4 <= e->length &&
                (uint64_t)count <= e->length - delta / 4) {
                start = (size_t)(delta / 4);
                length = (size_t)count;
                matches = true;
            }
        }
        if (matches && e->floats == floats &&
            strcmp(agi_cache_path(e),path) == 0) {
            *link = e->next;
            e->next = agi_file_cache_head;
            agi_file_cache_head = e;
            agi_list_f64 xs = agi_io_list(length);
            if (length) memcpy(xs.data,e->data + start,length * sizeof(double));
            if (agi_file_cache_hit_count < INT64_MAX) ++agi_file_cache_hit_count;
            *found = true;
            return xs;
        }
        link = &e->next;
    }
    return empty;
}
static void agi_cache_save(const char *path, int64_t offset, int64_t count, bool floats,
                           agi_list_f64 xs, uint64_t epoch) {
    if (!agi_file_cache_limit || epoch != agi_cache_epoch() ||
        agi_file_cache_seen != epoch) return;
    size_t path_len = strlen(path) + 1;
    if (path_len > SIZE_MAX - sizeof(agi_file_cache_entry) ||
        xs.length > (SIZE_MAX - sizeof(agi_file_cache_entry) - path_len)/sizeof(double)) return;
    size_t cost = sizeof(agi_file_cache_entry) + path_len + xs.length*sizeof(double);
    if (cost > agi_file_cache_limit) return;
    while (agi_file_cache_entries >= 64 || agi_file_cache_used > agi_file_cache_limit - cost) {
        agi_file_cache_entry **tail = &agi_file_cache_head;
        while ((*tail)->next) tail = &(*tail)->next;
        agi_file_cache_used -= (*tail)->cost;
        --agi_file_cache_entries;
        free(*tail);
        *tail = NULL;
    }
    agi_file_cache_entry *e = (agi_file_cache_entry *)malloc(cost);
    if (!e) return; /* Cache is optional. Preserve successful reads on OOM. */
    e->offset = offset; e->count = count; e->floats = floats;
    e->length = xs.length; e->cost = cost;
    if (xs.length) memcpy(e->data,xs.data,xs.length*sizeof(double));
    memcpy((char *)(e->data + e->length),path,path_len);
    e->next = agi_file_cache_head;
    agi_file_cache_head = e;
    agi_file_cache_used += cost;
    ++agi_file_cache_entries;
}
#undef AGI_CACHE_TLS
